//! Safe wrapper around the official Corsair iCUE SDK v4.
//!
//! * [`ffi`] contains the raw, hand-written bindings.
//! * [`Sdk`] loads the DLL at run time and exposes the lighting part of the
//!   API with Rust types. Only one `Sdk` can exist per process because the C
//!   library keeps global state.
//!
//! The wrapper never talks to hardware directly: every call goes through
//! iCUE, which must be running with "Enable SDK" switched on.

pub mod ffi;

use std::ffi::c_void;
use std::os::raw::{c_char, c_int};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// File name of the 64-bit SDK DLL as shipped in the official release zip.
pub const DLL_NAME: &str = "iCUESDK.x64_2019.dll";
/// SDK release the bindings were written against.
pub const SDK_VERSION: &str = "4.0.84";
/// Official download for [`SDK_VERSION`].
pub const SDK_DOWNLOAD_URL: &str =
    "https://github.com/CorsairOfficial/cue-sdk/releases/download/v4.0.84/iCUESDK_4.0.84.zip";
/// SHA-256 of `redist/x64/iCUESDK.x64_2019.dll` inside that zip.
pub const SDK_DLL_SHA256: &str = "d72fd819b91fd1d3b0c3db2ea17a47dcfe3b38e26269aa967ecfee10d2e93884";
/// Environment variable that overrides the DLL location.
pub const DLL_ENV: &str = "ICUE_SDK_DLL";

/// One LED and its colour, laid out exactly like the C `CorsairLedColor`.
pub type LedColor = ffi::CorsairLedColor;

/// Errors reported by SDK functions (`CorsairError`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SdkError {
    #[error("not connected to iCUE (iCUE is not running or the SDK is disabled in iCUE settings)")]
    NotConnected,
    #[error("another SDK client holds exclusive control")]
    NoControl,
    #[error("iCUE does not support this SDK function (incompatible protocol)")]
    IncompatibleProtocol,
    #[error("invalid arguments")]
    InvalidArguments,
    #[error("operation not allowed in the current state")]
    InvalidOperation,
    #[error("device not found (it may have been disconnected)")]
    DeviceNotFound,
    #[error("not allowed by iCUE settings")]
    NotAllowed,
    #[error("unknown SDK error code {0}")]
    Unknown(i32),
}

impl SdkError {
    fn check(code: ffi::CorsairError) -> Result<(), SdkError> {
        match code {
            ffi::CE_Success => Ok(()),
            ffi::CE_NotConnected => Err(SdkError::NotConnected),
            ffi::CE_NoControl => Err(SdkError::NoControl),
            ffi::CE_IncompatibleProtocol => Err(SdkError::IncompatibleProtocol),
            ffi::CE_InvalidArguments => Err(SdkError::InvalidArguments),
            ffi::CE_InvalidOperation => Err(SdkError::InvalidOperation),
            ffi::CE_DeviceNotFound => Err(SdkError::DeviceNotFound),
            ffi::CE_NotAllowed => Err(SdkError::NotAllowed),
            other => Err(SdkError::Unknown(other)),
        }
    }
}

/// Errors while locating or loading the DLL.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("the iCUE SDK is already loaded in this process")]
    AlreadyLoaded,
    #[error(
        "{DLL_NAME} was not found (looked in: {}). Run `icue-mqtt-bridge fetch-sdk` or copy the DLL from the official SDK release next to the exe",
        .0.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("; ")
    )]
    NotFound(Vec<PathBuf>),
    #[error("failed to load {path}: {source}")]
    Load {
        path: PathBuf,
        #[source]
        source: libloading::Error,
    },
}

/// Session states (`CorsairSessionState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionState {
    Invalid,
    Closed,
    Connecting,
    Timeout,
    ConnectionRefused,
    ConnectionLost,
    Connected,
}

impl SessionState {
    fn from_raw(raw: ffi::CorsairSessionState) -> Self {
        match raw {
            ffi::CSS_Closed => Self::Closed,
            ffi::CSS_Connecting => Self::Connecting,
            ffi::CSS_Timeout => Self::Timeout,
            ffi::CSS_ConnectionRefused => Self::ConnectionRefused,
            ffi::CSS_ConnectionLost => Self::ConnectionLost,
            ffi::CSS_Connected => Self::Connected,
            _ => Self::Invalid,
        }
    }

    /// Stable lowercase name used in logs and on MQTT.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Closed => "closed",
            Self::Connecting => "connecting",
            Self::Timeout => "timeout",
            Self::ConnectionRefused => "connection_refused",
            Self::ConnectionLost => "connection_lost",
            Self::Connected => "connected",
        }
    }
}

/// Device categories (`CorsairDeviceType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceType {
    Unknown,
    Keyboard,
    Mouse,
    Mousemat,
    Headset,
    HeadsetStand,
    FanLedController,
    LedController,
    MemoryModule,
    Cooler,
    Motherboard,
    GraphicsCard,
    Touchbar,
    GameController,
}

impl DeviceType {
    pub const ALL: [DeviceType; 14] = [
        Self::Unknown,
        Self::Keyboard,
        Self::Mouse,
        Self::Mousemat,
        Self::Headset,
        Self::HeadsetStand,
        Self::FanLedController,
        Self::LedController,
        Self::MemoryModule,
        Self::Cooler,
        Self::Motherboard,
        Self::GraphicsCard,
        Self::Touchbar,
        Self::GameController,
    ];

    fn from_raw(raw: ffi::CorsairDeviceType) -> Self {
        match raw {
            ffi::CDT_Keyboard => Self::Keyboard,
            ffi::CDT_Mouse => Self::Mouse,
            ffi::CDT_Mousemat => Self::Mousemat,
            ffi::CDT_Headset => Self::Headset,
            ffi::CDT_HeadsetStand => Self::HeadsetStand,
            ffi::CDT_FanLedController => Self::FanLedController,
            ffi::CDT_LedController => Self::LedController,
            ffi::CDT_MemoryModule => Self::MemoryModule,
            ffi::CDT_Cooler => Self::Cooler,
            ffi::CDT_Motherboard => Self::Motherboard,
            ffi::CDT_GraphicsCard => Self::GraphicsCard,
            ffi::CDT_Touchbar => Self::Touchbar,
            ffi::CDT_GameController => Self::GameController,
            _ => Self::Unknown,
        }
    }

    /// Stable snake_case name used in the config file and on MQTT.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Keyboard => "keyboard",
            Self::Mouse => "mouse",
            Self::Mousemat => "mousemat",
            Self::Headset => "headset",
            Self::HeadsetStand => "headset_stand",
            Self::FanLedController => "fan_led_controller",
            Self::LedController => "led_controller",
            Self::MemoryModule => "memory_module",
            Self::Cooler => "cooler",
            Self::Motherboard => "motherboard",
            Self::GraphicsCard => "graphics_card",
            Self::Touchbar => "touchbar",
            Self::GameController => "game_controller",
        }
    }

    /// Parses the name produced by [`DeviceType::as_str`] (case-insensitive,
    /// `-` and space accepted instead of `_`).
    pub fn parse(name: &str) -> Option<Self> {
        let key = name.trim().to_ascii_lowercase().replace(['-', ' '], "_");
        Self::ALL.into_iter().find(|t| t.as_str() == key)
    }
}

/// What is plugged into a controller channel (`CorsairChannelDeviceType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChannelDeviceKind {
    Unknown,
    HdFan,
    SpFan,
    LlFan,
    MlFan,
    QlFan,
    EightLedFan,
    Strip,
    Dap,
    Pump,
    Dram,
    WaterBlock,
    QxFan,
}

impl ChannelDeviceKind {
    fn from_raw(raw: ffi::CorsairChannelDeviceType) -> Self {
        match raw {
            ffi::CCDT_HD_Fan => Self::HdFan,
            ffi::CCDT_SP_Fan => Self::SpFan,
            ffi::CCDT_LL_Fan => Self::LlFan,
            ffi::CCDT_ML_Fan => Self::MlFan,
            ffi::CCDT_QL_Fan => Self::QlFan,
            ffi::CCDT_8LedSeriesFan => Self::EightLedFan,
            ffi::CCDT_Strip => Self::Strip,
            ffi::CCDT_DAP => Self::Dap,
            ffi::CCDT_Pump => Self::Pump,
            ffi::CCDT_DRAM => Self::Dram,
            ffi::CCDT_WaterBlock => Self::WaterBlock,
            ffi::CCDT_QX_Fan => Self::QxFan,
            _ => Self::Unknown,
        }
    }

    /// Human readable name, e.g. `QL fan`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "LED device",
            Self::HdFan => "HD fan",
            Self::SpFan => "SP fan",
            Self::LlFan => "LL fan",
            Self::MlFan => "ML fan",
            Self::QlFan => "QL fan",
            Self::EightLedFan => "8-LED fan",
            Self::Strip => "LED strip",
            Self::Dap => "DAP",
            Self::Pump => "Pump",
            Self::Dram => "DRAM",
            Self::WaterBlock => "Water block",
            Self::QxFan => "QX fan",
        }
    }
}

/// One fan, strip or other LED device plugged into a controller channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelDevice {
    pub kind: ChannelDeviceKind,
    pub led_count: u32,
}

/// Access levels for [`Sdk::request_control`] (`CorsairAccessLevel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessLevel {
    /// Shared mode (default): the client paints on its own layer.
    Shared,
    /// Exclusive lighting: iCUE and all other clients are hidden.
    ExclusiveLightingControl,
}

/// `major.minor.patch` version triple.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Version {
    pub major: i32,
    pub minor: i32,
    pub patch: i32,
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl From<ffi::CorsairVersion> for Version {
    fn from(v: ffi::CorsairVersion) -> Self {
        Self {
            major: v.major,
            minor: v.minor,
            patch: v.patch,
        }
    }
}

/// Versions of the SDK client (the DLL), the SDK server inside iCUE and iCUE
/// itself. Server and host are `0.0.0` while not connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionDetails {
    pub client: Version,
    pub server: Version,
    pub host: Version,
}

impl From<ffi::CorsairSessionDetails> for SessionDetails {
    fn from(d: ffi::CorsairSessionDetails) -> Self {
        Self {
            client: d.clientVersion.into(),
            server: d.serverVersion.into(),
            host: d.serverHostVersion.into(),
        }
    }
}

/// Information about one device (`CorsairDeviceInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub device_type: DeviceType,
    pub serial: String,
    pub model: String,
    pub led_count: u32,
    pub channel_count: u32,
}

/// One LED and its position (`CorsairLedPosition`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LedPosition {
    pub id: u32,
    pub x: f64,
    pub y: f64,
}

/// Notifications delivered on SDK-owned threads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SdkEvent {
    /// The session moved to a new state.
    Session {
        state: SessionState,
        details: SessionDetails,
    },
    /// A device appeared or went away.
    DeviceConnection { device_id: String, connected: bool },
}

type Handler = Box<dyn Fn(SdkEvent) + Send + Sync + 'static>;

static LOADED: AtomicBool = AtomicBool::new(false);

/// Handle to the loaded SDK. Dropping it releases control and disconnects.
pub struct Sdk {
    api: ffi::Api,
    dll_path: PathBuf,
    // Double box: the outer box gives the trait object a stable thin address
    // that is handed to the C library as callback context.
    handler: Mutex<Option<Box<Handler>>>,
    // Serialises calls into the C library; its thread-safety is undocumented.
    call: Mutex<()>,
}

impl std::fmt::Debug for Sdk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sdk")
            .field("dll_path", &self.dll_path)
            .finish()
    }
}

/// Places where the DLL is looked for, in order: `ICUE_SDK_DLL`, next to the
/// exe, `%LOCALAPPDATA%\icue-mqtt-bridge\sdk`, then `vendor/icue-sdk` below
/// the current directory (development checkouts).
pub fn default_dll_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(p) = std::env::var_os(DLL_ENV) {
        out.push(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join(DLL_NAME));
        }
    }
    if let Some(dir) = user_sdk_dir() {
        out.push(dir.join(DLL_NAME));
    }
    if let Ok(cwd) = std::env::current_dir() {
        out.push(cwd.join("vendor").join("icue-sdk").join(DLL_NAME));
    }
    out
}

/// `%LOCALAPPDATA%\icue-mqtt-bridge\sdk`, where `fetch-sdk` stores the DLL.
pub fn user_sdk_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("icue-mqtt-bridge").join("sdk"))
}

fn id_to_c(id: &str) -> ffi::CorsairDeviceId {
    let mut buf = [0 as c_char; ffi::CORSAIR_STRING_SIZE_M];
    for (dst, src) in buf
        .iter_mut()
        .zip(id.bytes().take(ffi::CORSAIR_STRING_SIZE_M - 1))
    {
        *dst = src as c_char;
    }
    buf
}

fn c_to_string(raw: &[c_char]) -> String {
    let bytes: Vec<u8> = raw
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

unsafe extern "C" fn session_trampoline(
    context: *mut c_void,
    event: *const ffi::CorsairSessionStateChanged,
) {
    if context.is_null() || event.is_null() {
        return;
    }
    // SAFETY: `context` is the address of the boxed handler owned by `Sdk`,
    // which outlives the session; `event` is valid for the duration of the call.
    let handler = &*(context as *const Handler);
    let event = *event;
    let _ = catch_unwind(AssertUnwindSafe(|| {
        handler(SdkEvent::Session {
            state: SessionState::from_raw(event.state),
            details: event.details.into(),
        });
    }));
}

unsafe extern "C" fn event_trampoline(context: *mut c_void, event: *const ffi::CorsairEvent) {
    if context.is_null() || event.is_null() {
        return;
    }
    let event = *event;
    if event.id != ffi::CEI_DeviceConnectionStatusChangedEvent || event.data.is_null() {
        return;
    }
    // SAFETY: for this event id the union holds a valid pointer to a
    // CorsairDeviceConnectionStatusChangedEvent (see iCUESDK.h).
    let data = &*(event.data as *const ffi::CorsairDeviceConnectionStatusChangedEvent);
    let handler = &*(context as *const Handler);
    let device_id = c_to_string(&data.deviceId);
    let connected = data.isConnected;
    let _ = catch_unwind(AssertUnwindSafe(|| {
        handler(SdkEvent::DeviceConnection {
            device_id,
            connected,
        });
    }));
}

impl Sdk {
    /// Loads the DLL from the first existing candidate path.
    pub fn load(candidates: &[PathBuf]) -> Result<Self, LoadError> {
        let path = candidates
            .iter()
            .find(|p| p.is_file())
            .ok_or_else(|| LoadError::NotFound(candidates.to_vec()))?;
        Self::load_from(path)
    }

    /// Loads the DLL using [`default_dll_candidates`].
    pub fn load_default() -> Result<Self, LoadError> {
        Self::load(&default_dll_candidates())
    }

    /// Loads the DLL from an explicit path.
    pub fn load_from(path: &Path) -> Result<Self, LoadError> {
        if LOADED.swap(true, Ordering::SeqCst) {
            return Err(LoadError::AlreadyLoaded);
        }
        // SAFETY: loading a DLL runs its initialisers; the path points at the
        // Corsair-signed SDK DLL chosen by the user. The symbol signatures
        // come from the official header.
        let api =
            unsafe { libloading::Library::new(path).and_then(|lib| ffi::Api::from_library(lib)) };
        match api {
            Ok(api) => Ok(Self {
                api,
                dll_path: path.to_path_buf(),
                handler: Mutex::new(None),
                call: Mutex::new(()),
            }),
            Err(source) => {
                LOADED.store(false, Ordering::SeqCst);
                Err(LoadError::Load {
                    path: path.to_path_buf(),
                    source,
                })
            }
        }
    }

    /// Path the DLL was loaded from.
    pub fn dll_path(&self) -> &Path {
        &self.dll_path
    }

    fn context(&self) -> *mut c_void {
        let guard = self.handler.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(boxed) => (&**boxed) as *const Handler as *mut c_void,
            None => std::ptr::null_mut(),
        }
    }

    /// `CorsairConnect`: starts the session. The SDK keeps retrying on its
    /// own while iCUE is not available; every state change is reported to
    /// `handler` on an SDK thread. The handler must not call back into the
    /// SDK; forward the event to another thread instead.
    pub fn connect<F>(&self, handler: F) -> Result<(), SdkError>
    where
        F: Fn(SdkEvent) + Send + Sync + 'static,
    {
        {
            let mut guard = self.handler.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_some() {
                return Err(SdkError::InvalidOperation);
            }
            *guard = Some(Box::new(Box::new(handler)));
        }
        let ctx = self.context();
        let _call = self.call.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the trampoline and context stay valid until `disconnect`.
        let result =
            SdkError::check(unsafe { (self.api.CorsairConnect)(Some(session_trampoline), ctx) });
        if result.is_err() {
            drop(_call);
            self.handler
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
        }
        result
    }

    /// `CorsairSubscribeForEvents`: device connect/disconnect notifications go
    /// to the handler given to [`Sdk::connect`]. Returns `NotConnected` until
    /// the session is up, so call it after the `Connected` state arrives.
    pub fn subscribe_events(&self) -> Result<(), SdkError> {
        let ctx = self.context();
        if ctx.is_null() {
            return Err(SdkError::InvalidOperation);
        }
        let _call = self.call.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: see `connect`.
        SdkError::check(unsafe {
            (self.api.CorsairSubscribeForEvents)(Some(event_trampoline), ctx)
        })
    }

    /// `CorsairGetSessionDetails`.
    pub fn session_details(&self) -> Result<SessionDetails, SdkError> {
        let mut raw = ffi::CorsairSessionDetails::default();
        let _call = self.call.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: `raw` is a valid out pointer.
        SdkError::check(unsafe { (self.api.CorsairGetSessionDetails)(&mut raw) })?;
        Ok(raw.into())
    }

    /// `CorsairGetDevices` with the `CDT_All` filter.
    pub fn devices(&self) -> Result<Vec<DeviceInfo>, SdkError> {
        let filter = ffi::CorsairDeviceFilter {
            deviceTypeMask: ffi::CDT_All,
        };
        // SAFETY: CorsairDeviceInfo is plain old data; all-zero is valid.
        let mut buf: Vec<ffi::CorsairDeviceInfo> =
            vec![unsafe { std::mem::zeroed() }; ffi::CORSAIR_DEVICE_COUNT_MAX];
        let mut size: c_int = 0;
        {
            let _call = self.call.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: buffer length matches `sizeMax`.
            SdkError::check(unsafe {
                (self.api.CorsairGetDevices)(
                    &filter,
                    buf.len() as c_int,
                    buf.as_mut_ptr(),
                    &mut size,
                )
            })?;
        }
        let count = (size.max(0) as usize).min(buf.len());
        Ok(buf[..count]
            .iter()
            .map(|d| DeviceInfo {
                id: c_to_string(&d.id),
                device_type: DeviceType::from_raw(d.type_),
                serial: c_to_string(&d.serial),
                model: c_to_string(&d.model),
                led_count: d.ledCount.max(0) as u32,
                channel_count: d.channelCount.max(0) as u32,
            })
            .collect())
    }

    /// `CorsairGetLedPositions`: the LEDs the SDK can paint on a device.
    pub fn led_positions(&self, device_id: &str) -> Result<Vec<LedPosition>, SdkError> {
        let id = id_to_c(device_id);
        let mut buf = vec![ffi::CorsairLedPosition::default(); ffi::CORSAIR_DEVICE_LEDCOUNT_MAX];
        let mut size: c_int = 0;
        {
            let _call = self.call.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: buffer length matches `sizeMax`; id is NUL terminated.
            SdkError::check(unsafe {
                (self.api.CorsairGetLedPositions)(
                    id.as_ptr(),
                    buf.len() as c_int,
                    buf.as_mut_ptr(),
                    &mut size,
                )
            })?;
        }
        let count = (size.max(0) as usize).min(buf.len());
        Ok(buf[..count]
            .iter()
            .map(|p| LedPosition {
                id: p.id,
                x: p.cx,
                y: p.cy,
            })
            .collect())
    }

    /// Reads an integer-array device property and frees the SDK's copy.
    fn read_int_array(
        &self,
        device_id: &str,
        property: ffi::CorsairDevicePropertyId,
        index: u32,
    ) -> Result<Vec<i32>, SdkError> {
        let id = id_to_c(device_id);
        // SAFETY: CorsairProperty is plain old data; all-zero is valid.
        let mut raw: ffi::CorsairProperty = unsafe { std::mem::zeroed() };
        let _call = self.call.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: id is NUL terminated and `raw` is a valid out pointer.
        SdkError::check(unsafe {
            (self.api.CorsairReadDeviceProperty)(id.as_ptr(), property, index, &mut raw)
        })?;
        let values = if raw.type_ == ffi::CT_Int32_Array {
            // SAFETY: for this type the union holds a pointer to `count`
            // integers owned by the SDK until CorsairFreeProperty.
            unsafe {
                let array = raw.value.int32_array;
                if array.items.is_null() {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts(array.items, array.count as usize).to_vec()
                }
            }
        } else if raw.type_ == ffi::CT_Int32 {
            // SAFETY: for this type the union holds a plain integer.
            vec![unsafe { raw.value.int32 }]
        } else {
            Vec::new()
        };
        // SAFETY: `raw` came from CorsairReadDeviceProperty.
        let _ = unsafe { (self.api.CorsairFreeProperty)(&mut raw) };
        Ok(values)
    }

    /// The fans, strips and other LED devices on each channel of a
    /// controller, in channel order (`CDPI_ChannelDeviceLedCountArray` and
    /// `CDPI_ChannelDeviceTypeArray`). A channel that cannot be read is
    /// returned empty.
    pub fn channel_devices(&self, device_id: &str, channel_count: u32) -> Vec<Vec<ChannelDevice>> {
        (0..channel_count)
            .map(|channel| {
                let counts = self
                    .read_int_array(device_id, ffi::CDPI_ChannelDeviceLedCountArray, channel)
                    .unwrap_or_default();
                let kinds = self
                    .read_int_array(device_id, ffi::CDPI_ChannelDeviceTypeArray, channel)
                    .unwrap_or_default();
                counts
                    .iter()
                    .enumerate()
                    .map(|(i, count)| ChannelDevice {
                        kind: ChannelDeviceKind::from_raw(kinds.get(i).copied().unwrap_or(0)),
                        led_count: (*count).max(0) as u32,
                    })
                    .collect()
            })
            .collect()
    }

    /// `CorsairSetLedColors` (synchronous). The colour is retained by iCUE
    /// until it is changed again. Alpha 0 makes an LED transparent so lower
    /// layers (the iCUE profile) show through.
    pub fn set_led_colors(&self, device_id: &str, colors: &[LedColor]) -> Result<(), SdkError> {
        if colors.is_empty() {
            return Ok(());
        }
        let id = id_to_c(device_id);
        let _call = self.call.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: pointer and length describe a valid slice.
        SdkError::check(unsafe {
            (self.api.CorsairSetLedColors)(id.as_ptr(), colors.len() as c_int, colors.as_ptr())
        })
    }

    /// `CorsairGetLedColors`: fills in the colour currently shown by the
    /// hardware for the LED ids in `colors`.
    pub fn get_led_colors(&self, device_id: &str, colors: &mut [LedColor]) -> Result<(), SdkError> {
        if colors.is_empty() {
            return Ok(());
        }
        let id = id_to_c(device_id);
        let _call = self.call.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: pointer and length describe a valid mutable slice.
        SdkError::check(unsafe {
            (self.api.CorsairGetLedColors)(id.as_ptr(), colors.len() as c_int, colors.as_mut_ptr())
        })
    }

    /// `CorsairSetLayerPriority`: iCUE paints at 127, shared clients default
    /// to 128; higher values are on top.
    pub fn set_layer_priority(&self, priority: u8) -> Result<(), SdkError> {
        let _call = self.call.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: plain value argument.
        SdkError::check(unsafe { (self.api.CorsairSetLayerPriority)(u32::from(priority)) })
    }

    /// `CorsairRequestControl`. `None` requests control for all devices.
    pub fn request_control(
        &self,
        device_id: Option<&str>,
        level: AccessLevel,
    ) -> Result<(), SdkError> {
        let id = device_id.map(id_to_c);
        let ptr = id.as_ref().map_or(std::ptr::null(), |b| b.as_ptr());
        let raw = match level {
            AccessLevel::Shared => ffi::CAL_Shared,
            AccessLevel::ExclusiveLightingControl => ffi::CAL_ExclusiveLightingControl,
        };
        let _call = self.call.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the SDK accepts NULL for "all devices".
        SdkError::check(unsafe { (self.api.CorsairRequestControl)(ptr, raw) })
    }

    /// `CorsairReleaseControl`. `None` releases control for all devices and
    /// resets the access level to shared.
    pub fn release_control(&self, device_id: Option<&str>) -> Result<(), SdkError> {
        let id = device_id.map(id_to_c);
        let ptr = id.as_ref().map_or(std::ptr::null(), |b| b.as_ptr());
        let _call = self.call.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the SDK accepts NULL for "all devices".
        SdkError::check(unsafe { (self.api.CorsairReleaseControl)(ptr) })
    }

    /// `CorsairUnsubscribeFromEvents` + `CorsairDisconnect`. iCUE drops every
    /// colour this client set, so the iCUE profile is visible again.
    pub fn disconnect(&self) -> Result<(), SdkError> {
        let had_handler = self
            .handler
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        if !had_handler {
            return Ok(());
        }
        let result = {
            let _call = self.call.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: no arguments. The session callback fires once more
            // (CSS_Closed) before CorsairDisconnect returns, so the handler
            // is only dropped afterwards.
            unsafe {
                let _ = (self.api.CorsairUnsubscribeFromEvents)();
                SdkError::check((self.api.CorsairDisconnect)())
            }
        };
        self.handler
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        result
    }
}

impl Drop for Sdk {
    fn drop(&mut self) {
        let _ = self.release_control(None);
        if let Err(err) = self.disconnect() {
            if err != SdkError::NotConnected {
                tracing::debug!("CorsairDisconnect failed: {err}");
            }
        }
        LOADED.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_type_names_round_trip() {
        for t in DeviceType::ALL {
            assert_eq!(DeviceType::parse(t.as_str()), Some(t));
        }
        assert_eq!(
            DeviceType::parse("Headset Stand"),
            Some(DeviceType::HeadsetStand)
        );
        assert_eq!(DeviceType::parse("nope"), None);
    }

    #[test]
    fn device_ids_are_nul_terminated_and_truncated() {
        let id = id_to_c("{abc}");
        assert_eq!(c_to_string(&id), "{abc}");
        let long = "x".repeat(500);
        let id = id_to_c(&long);
        assert_eq!(id[ffi::CORSAIR_STRING_SIZE_M - 1], 0);
        assert_eq!(c_to_string(&id).len(), ffi::CORSAIR_STRING_SIZE_M - 1);
    }

    #[test]
    fn error_codes_map_to_variants() {
        assert_eq!(SdkError::check(0), Ok(()));
        assert_eq!(SdkError::check(1), Err(SdkError::NotConnected));
        assert_eq!(SdkError::check(6), Err(SdkError::DeviceNotFound));
        assert_eq!(SdkError::check(42), Err(SdkError::Unknown(42)));
    }

    #[test]
    fn missing_dll_reports_the_searched_paths() {
        let err = Sdk::load(&[PathBuf::from("Z:/definitely/missing.dll")]).unwrap_err();
        assert!(matches!(err, LoadError::NotFound(_)));
        assert!(err.to_string().contains("fetch-sdk"));
    }
}
