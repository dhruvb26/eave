//! Typed reads of CoreAudio's hardware abstraction layer: the processes that
//! play audio and the devices that output it.

use std::{ffi::c_void, mem, ptr::NonNull};

use anyhow::{Result, bail, ensure};
use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectPropertySelector, kAudioDevicePropertyDeviceUID,
    kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertyTransportType,
    kAudioDeviceTransportTypeAggregate, kAudioDeviceTransportTypeBluetooth,
    kAudioDeviceTransportTypeBluetoothLE, kAudioDeviceTransportTypeVirtual,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioHardwarePropertyProcessObjectList,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
    kAudioProcessPropertyBundleID, kAudioProcessPropertyIsRunningInput,
    kAudioProcessPropertyIsRunningOutput, kAudioProcessPropertyPID,
};
use objc2_core_foundation::{CFRetained, CFString};

/// A process that has registered with the audio system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AudioProcess(AudioObjectID);

impl AudioProcess {
    pub fn all() -> Result<Vec<Self>> {
        let object_ids: Vec<AudioObjectID> = read_array(
            kAudioObjectSystemObject as AudioObjectID,
            kAudioHardwarePropertyProcessObjectList,
        )?;
        Ok(object_ids.into_iter().map(Self).collect())
    }

    pub(crate) fn object_id(self) -> AudioObjectID {
        self.0
    }

    pub fn process_id(self) -> Result<i32> {
        read_value(self.0, kAudioProcessPropertyPID)
    }

    pub fn is_running_output(self) -> Result<bool> {
        let is_running: u32 = read_value(self.0, kAudioProcessPropertyIsRunningOutput)?;
        Ok(is_running != 0)
    }

    /// Whether the process is recording, as an app does during a call.
    pub fn is_running_input(self) -> Result<bool> {
        let is_running: u32 = read_value(self.0, kAudioProcessPropertyIsRunningInput)?;
        Ok(is_running != 0)
    }

    pub fn bundle_id(self) -> Result<Option<String>> {
        let bundle_id = read_string(self.0, kAudioProcessPropertyBundleID)?;
        Ok(Some(bundle_id).filter(|bundle_id| !bundle_id.is_empty()))
    }
}

/// A device that plays audio, such as speakers or headphones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputDevice(AudioObjectID);

impl OutputDevice {
    pub fn system_default() -> Result<Self> {
        let device_id: AudioObjectID = read_value(
            kAudioObjectSystemObject as AudioObjectID,
            kAudioHardwarePropertyDefaultOutputDevice,
        )?;
        ensure!(device_id != 0, "no default output device");
        Ok(Self(device_id))
    }

    /// Identifies the device across reconnects and restarts.
    pub fn uid(self) -> Result<String> {
        read_string(self.0, kAudioDevicePropertyDeviceUID)
    }

    /// Changes when a Bluetooth headset switches between music and call mode.
    pub fn sample_rate(self) -> Result<f64> {
        read_value(self.0, kAudioDevicePropertyNominalSampleRate)
    }

    /// Whether the device already keeps itself in step with what it is fed.
    /// Correcting for clock drift on top of that makes Bluetooth and virtual
    /// devices crackle.
    pub(crate) fn corrects_its_own_drift(self) -> bool {
        read_value::<u32>(self.0, kAudioDevicePropertyTransportType).is_ok_and(|transport| {
            [
                kAudioDeviceTransportTypeBluetooth,
                kAudioDeviceTransportTypeBluetoothLE,
                kAudioDeviceTransportTypeVirtual,
                kAudioDeviceTransportTypeAggregate,
            ]
            .contains(&transport)
        })
    }
}

fn global_address(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

pub(crate) fn check(status: i32, selector: AudioObjectPropertySelector) -> Result<()> {
    if status != 0 {
        let selector_name = String::from_utf8_lossy(&selector.to_be_bytes()).into_owned();
        bail!("CoreAudio property '{selector_name}' failed with status {status}");
    }
    Ok(())
}

/// Reads a fixed-size plain-data property such as an integer.
pub(crate) fn read_value<T: Copy + Default>(
    object_id: AudioObjectID,
    selector: AudioObjectPropertySelector,
) -> Result<T> {
    let mut address = global_address(selector);
    let mut value = T::default();
    let mut byte_count = mem::size_of::<T>() as u32;
    // SAFETY: `value` is a live `T` and `byte_count` tells CoreAudio it may write
    // at most `size_of::<T>()` bytes into it.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object_id,
            NonNull::from(&mut address),
            0,
            std::ptr::null(),
            NonNull::from(&mut byte_count),
            NonNull::from(&mut value).cast::<c_void>(),
        )
    };
    check(status, selector)?;
    ensure!(
        byte_count as usize == mem::size_of::<T>(),
        "CoreAudio returned {byte_count} bytes for a {}-byte property",
        mem::size_of::<T>()
    );
    Ok(value)
}

/// Reads a variable-length property that is an array of plain-data items.
pub(crate) fn read_array<T: Copy + Default>(
    object_id: AudioObjectID,
    selector: AudioObjectPropertySelector,
) -> Result<Vec<T>> {
    let mut address = global_address(selector);
    let mut byte_count = 0_u32;
    // SAFETY: both pointers refer to live locals for the duration of the call.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            object_id,
            NonNull::from(&mut address),
            0,
            std::ptr::null(),
            NonNull::from(&mut byte_count),
        )
    };
    check(status, selector)?;

    let mut items = vec![T::default(); byte_count as usize / mem::size_of::<T>()];
    let Some(first_item) = items.first_mut() else {
        return Ok(items);
    };
    // SAFETY: `items` owns `byte_count` writable bytes starting at `first_item`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object_id,
            NonNull::from(&mut address),
            0,
            std::ptr::null(),
            NonNull::from(&mut byte_count),
            NonNull::from(first_item).cast::<c_void>(),
        )
    };
    check(status, selector)?;
    // The list can shrink between the size query and the read.
    items.truncate(byte_count as usize / mem::size_of::<T>());
    Ok(items)
}

pub(crate) fn read_string(
    object_id: AudioObjectID,
    selector: AudioObjectPropertySelector,
) -> Result<String> {
    let mut address = global_address(selector);
    let mut string_pointer: *const CFString = std::ptr::null();
    let mut byte_count = mem::size_of::<*const CFString>() as u32;
    // SAFETY: CoreAudio writes one CFStringRef into `string_pointer`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object_id,
            NonNull::from(&mut address),
            0,
            std::ptr::null(),
            NonNull::from(&mut byte_count),
            NonNull::from(&mut string_pointer).cast::<c_void>(),
        )
    };
    check(status, selector)?;
    let Some(string_pointer) = NonNull::new(string_pointer.cast_mut()) else {
        return Ok(String::new());
    };
    // SAFETY: CoreAudio string properties follow the Get rule exception documented
    // for `AudioObjectGetPropertyData`: the caller owns the returned reference.
    let string = unsafe { CFRetained::from_raw(string_pointer) };
    Ok(string.to_string())
}
