//! Hand-written bindings for the C API in `iCUESDK.h` (iCUE SDK v4.0.84,
//! protocol version 18).
//!
//! Names, values and layouts are copied from the official header
//! (<https://github.com/CorsairOfficial/cue-sdk/blob/master/src/include/iCUESDK.h>).
//! Only the lighting related part of the API is bound, plus reading the
//! channel properties that say which fans and strips hang off a controller;
//! key events and the other device properties are out of scope.
//!
//! The DLL is loaded at run time with `libloading` instead of being linked at
//! build time: the bridge must start (and explain what is missing) even when
//! the DLL is not installed.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use std::os::raw::{c_char, c_int, c_uint, c_void};

pub const CORSAIR_STRING_SIZE_M: usize = 128;
pub const CORSAIR_LAYER_PRIORITY_MAX: c_uint = 255;
pub const CORSAIR_DEVICE_COUNT_MAX: usize = 64;
pub const CORSAIR_DEVICE_LEDCOUNT_MAX: usize = 512;

pub type CorsairDeviceId = [c_char; CORSAIR_STRING_SIZE_M];
pub type CorsairLedLuid = c_uint;

/// `enum CorsairError`
pub type CorsairError = c_int;
pub const CE_Success: CorsairError = 0;
pub const CE_NotConnected: CorsairError = 1;
pub const CE_NoControl: CorsairError = 2;
pub const CE_IncompatibleProtocol: CorsairError = 3;
pub const CE_InvalidArguments: CorsairError = 4;
pub const CE_InvalidOperation: CorsairError = 5;
pub const CE_DeviceNotFound: CorsairError = 6;
pub const CE_NotAllowed: CorsairError = 7;

/// `enum CorsairSessionState`
pub type CorsairSessionState = c_int;
pub const CSS_Invalid: CorsairSessionState = 0;
pub const CSS_Closed: CorsairSessionState = 1;
pub const CSS_Connecting: CorsairSessionState = 2;
pub const CSS_Timeout: CorsairSessionState = 3;
pub const CSS_ConnectionRefused: CorsairSessionState = 4;
pub const CSS_ConnectionLost: CorsairSessionState = 5;
pub const CSS_Connected: CorsairSessionState = 6;

/// `enum CorsairDeviceType` (bit flags)
pub type CorsairDeviceType = c_int;
pub const CDT_Unknown: CorsairDeviceType = 0x0000;
pub const CDT_Keyboard: CorsairDeviceType = 0x0001;
pub const CDT_Mouse: CorsairDeviceType = 0x0002;
pub const CDT_Mousemat: CorsairDeviceType = 0x0004;
pub const CDT_Headset: CorsairDeviceType = 0x0008;
pub const CDT_HeadsetStand: CorsairDeviceType = 0x0010;
pub const CDT_FanLedController: CorsairDeviceType = 0x0020;
pub const CDT_LedController: CorsairDeviceType = 0x0040;
pub const CDT_MemoryModule: CorsairDeviceType = 0x0080;
pub const CDT_Cooler: CorsairDeviceType = 0x0100;
pub const CDT_Motherboard: CorsairDeviceType = 0x0200;
pub const CDT_GraphicsCard: CorsairDeviceType = 0x0400;
pub const CDT_Touchbar: CorsairDeviceType = 0x0800;
pub const CDT_GameController: CorsairDeviceType = 0x1000;
/// `CDT_All = 0xFFFFFFFF`
pub const CDT_All: CorsairDeviceType = -1;

/// `enum CorsairEventId`
pub type CorsairEventId = c_int;
pub const CEI_Invalid: CorsairEventId = 0;
pub const CEI_DeviceConnectionStatusChangedEvent: CorsairEventId = 1;
pub const CEI_KeyEvent: CorsairEventId = 2;

/// `enum CorsairAccessLevel`
pub type CorsairAccessLevel = c_int;
pub const CAL_Shared: CorsairAccessLevel = 0;
pub const CAL_ExclusiveLightingControl: CorsairAccessLevel = 1;
pub const CAL_ExclusiveKeyEventsListening: CorsairAccessLevel = 2;
pub const CAL_ExclusiveLightingControlAndKeyEventsListening: CorsairAccessLevel = 3;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CorsairVersion {
    pub major: c_int,
    pub minor: c_int,
    pub patch: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CorsairSessionDetails {
    pub clientVersion: CorsairVersion,
    pub serverVersion: CorsairVersion,
    pub serverHostVersion: CorsairVersion,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CorsairSessionStateChanged {
    pub state: CorsairSessionState,
    pub details: CorsairSessionDetails,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CorsairDeviceInfo {
    pub type_: CorsairDeviceType,
    pub id: CorsairDeviceId,
    pub serial: [c_char; CORSAIR_STRING_SIZE_M],
    pub model: [c_char; CORSAIR_STRING_SIZE_M],
    pub ledCount: c_int,
    pub channelCount: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CorsairLedPosition {
    pub id: CorsairLedLuid,
    pub cx: f64,
    pub cy: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CorsairDeviceFilter {
    pub deviceTypeMask: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CorsairDeviceConnectionStatusChangedEvent {
    pub deviceId: CorsairDeviceId,
    pub isConnected: bool,
}

/// `struct CorsairEvent`. The anonymous union holds one pointer; which member
/// is valid depends on `id`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CorsairEvent {
    pub id: CorsairEventId,
    pub data: *const c_void,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CorsairLedColor {
    pub id: CorsairLedLuid,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// `enum CorsairDevicePropertyId` (only the channel properties are used)
pub type CorsairDevicePropertyId = c_int;
pub const CDPI_ChannelLedCount: CorsairDevicePropertyId = 10;
pub const CDPI_ChannelDeviceCount: CorsairDevicePropertyId = 11;
pub const CDPI_ChannelDeviceLedCountArray: CorsairDevicePropertyId = 12;
pub const CDPI_ChannelDeviceTypeArray: CorsairDevicePropertyId = 13;

/// `enum CorsairDataType`
pub type CorsairDataType = c_int;
pub const CT_Int32: CorsairDataType = 1;
pub const CT_Int32_Array: CorsairDataType = 17;

/// `enum CorsairChannelDeviceType`
pub type CorsairChannelDeviceType = c_int;
pub const CCDT_Invalid: CorsairChannelDeviceType = 0;
pub const CCDT_HD_Fan: CorsairChannelDeviceType = 1;
pub const CCDT_SP_Fan: CorsairChannelDeviceType = 2;
pub const CCDT_LL_Fan: CorsairChannelDeviceType = 3;
pub const CCDT_ML_Fan: CorsairChannelDeviceType = 4;
pub const CCDT_QL_Fan: CorsairChannelDeviceType = 5;
pub const CCDT_8LedSeriesFan: CorsairChannelDeviceType = 6;
pub const CCDT_Strip: CorsairChannelDeviceType = 7;
pub const CCDT_DAP: CorsairChannelDeviceType = 8;
pub const CCDT_Pump: CorsairChannelDeviceType = 9;
pub const CCDT_DRAM: CorsairChannelDeviceType = 10;
pub const CCDT_WaterBlock: CorsairChannelDeviceType = 11;
pub const CCDT_QX_Fan: CorsairChannelDeviceType = 12;

/// `struct CorsairDataType_Int32Array`
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CorsairDataType_Int32Array {
    pub items: *mut c_int,
    pub count: c_uint,
}

/// `union CorsairDataValue`. Every array member has the layout of
/// [`CorsairDataType_Int32Array`] (a pointer and a count); only the members
/// this crate reads are declared.
#[repr(C)]
#[derive(Clone, Copy)]
pub union CorsairDataValue {
    pub boolean: bool,
    pub int32: c_int,
    pub float64: f64,
    pub string: *mut c_char,
    pub int32_array: CorsairDataType_Int32Array,
}

/// `struct CorsairProperty`. Values returned by `CorsairReadDeviceProperty`
/// must be given back with `CorsairFreeProperty`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CorsairProperty {
    pub type_: CorsairDataType,
    pub value: CorsairDataValue,
}

pub type CorsairSessionStateChangedHandler =
    unsafe extern "C" fn(context: *mut c_void, eventData: *const CorsairSessionStateChanged);
pub type CorsairEventHandler =
    unsafe extern "C" fn(context: *mut c_void, event: *const CorsairEvent);

macro_rules! sdk_api {
    ($( fn $name:ident ( $( $arg:ident : $ty:ty ),* ) ; )*) => {
        /// Function table resolved from the SDK DLL.
        pub struct Api {
            $( pub $name: unsafe extern "C" fn( $( $arg : $ty ),* ) -> CorsairError, )*
            // Keeps the DLL mapped for as long as the function pointers live.
            _lib: libloading::Library,
        }

        impl Api {
            /// Resolves all symbols.
            ///
            /// # Safety
            /// `lib` must be a genuine iCUE SDK v4 DLL; the symbols are
            /// trusted to have the signatures declared here.
            pub unsafe fn from_library(lib: libloading::Library) -> Result<Self, libloading::Error> {
                $(
                    let $name = *lib.get::<unsafe extern "C" fn( $( $arg : $ty ),* ) -> CorsairError>(
                        concat!(stringify!($name), "\0").as_bytes(),
                    )?;
                )*
                Ok(Self { $( $name, )* _lib: lib })
            }
        }
    };
}

sdk_api! {
    fn CorsairConnect(onStateChanged: Option<CorsairSessionStateChangedHandler>, context: *mut c_void);
    fn CorsairGetSessionDetails(details: *mut CorsairSessionDetails);
    fn CorsairDisconnect();
    fn CorsairGetDevices(filter: *const CorsairDeviceFilter, sizeMax: c_int, devices: *mut CorsairDeviceInfo, size: *mut c_int);
    fn CorsairGetDeviceInfo(deviceId: *const c_char, deviceInfo: *mut CorsairDeviceInfo);
    fn CorsairGetLedPositions(deviceId: *const c_char, sizeMax: c_int, ledPositions: *mut CorsairLedPosition, size: *mut c_int);
    fn CorsairSubscribeForEvents(onEvent: Option<CorsairEventHandler>, context: *mut c_void);
    fn CorsairUnsubscribeFromEvents();
    fn CorsairSetLedColors(deviceId: *const c_char, size: c_int, ledColors: *const CorsairLedColor);
    fn CorsairGetLedColors(deviceId: *const c_char, size: c_int, ledColors: *mut CorsairLedColor);
    fn CorsairSetLayerPriority(priority: c_uint);
    fn CorsairRequestControl(deviceId: *const c_char, accessLevel: CorsairAccessLevel);
    fn CorsairReleaseControl(deviceId: *const c_char);
    fn CorsairReadDeviceProperty(deviceId: *const c_char, propertyId: CorsairDevicePropertyId, index: c_uint, property: *mut CorsairProperty);
    fn CorsairFreeProperty(property: *mut CorsairProperty);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    // Layout checks against the MSVC x64 ABI the DLL was built with.
    #[test]
    fn struct_layouts_match_the_c_header() {
        assert_eq!(size_of::<CorsairVersion>(), 12);
        assert_eq!(size_of::<CorsairSessionDetails>(), 36);
        assert_eq!(size_of::<CorsairSessionStateChanged>(), 40);
        assert_eq!(size_of::<CorsairDeviceInfo>(), 4 + 128 * 3 + 8);
        assert_eq!(size_of::<CorsairLedPosition>(), 24);
        assert_eq!(size_of::<CorsairLedColor>(), 8);
        assert_eq!(size_of::<CorsairDeviceConnectionStatusChangedEvent>(), 129);
        assert_eq!(size_of::<CorsairEvent>(), 16);
        assert_eq!(size_of::<CorsairDataType_Int32Array>(), 16);
        assert_eq!(size_of::<CorsairDataValue>(), 16);
        assert_eq!(size_of::<CorsairProperty>(), 24);
    }
}
