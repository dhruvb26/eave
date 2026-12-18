//! Capturing a process's audio and replaying it to an output device.

use std::ptr::NonNull;

use anyhow::{Context as _, Result, ensure};
use objc2::{AnyThread as _, rc::Retained, runtime::AnyObject};
use objc2_core_audio::{
    AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap,
    AudioHardwareDestroyAggregateDevice, AudioHardwareDestroyProcessTap, AudioObjectID,
    CATapDescription, CATapMuteBehavior, kAudioAggregateDeviceIsPrivateKey,
    kAudioAggregateDeviceMainSubDeviceKey, kAudioAggregateDeviceNameKey,
    kAudioAggregateDeviceSubDeviceListKey, kAudioAggregateDeviceTapAutoStartKey,
    kAudioAggregateDeviceTapListKey, kAudioAggregateDeviceUIDKey, kAudioHardwarePropertyDevices,
    kAudioObjectSystemObject, kAudioSubDeviceUIDKey, kAudioSubTapDriftCompensationKey,
    kAudioSubTapUIDKey, kAudioTapPropertyFormat,
};
use objc2_core_audio_types::{
    AudioStreamBasicDescription, kAudioFormatFlagIsFloat, kAudioFormatLinearPCM,
};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSMutableDictionary, NSNumber, NSString};

use crate::hal::{AudioProcess, OutputDevice, check, read_array, read_string, read_value};

/// What happens to a process's normal playback while it is tapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TappedPlayback {
    /// The process keeps playing as usual; the tap only listens.
    Audible,
    /// The process is silenced, so the tap's owner decides what is heard.
    Muted,
}

/// A tap that hands us the audio of the given processes. Dropping it restores
/// their normal playback.
pub struct ProcessTap {
    object_id: AudioObjectID,
    uid: String,
}

impl ProcessTap {
    pub fn new(processes: &[AudioProcess], name: &str, playback: TappedPlayback) -> Result<Self> {
        let mute_behavior = match playback {
            TappedPlayback::Audible => CATapMuteBehavior::Unmuted,
            TappedPlayback::Muted => CATapMuteBehavior::MutedWhenTapped,
        };
        let process_numbers: Vec<Retained<NSNumber>> = processes
            .iter()
            .map(|process| NSNumber::new_u32(process.object_id()))
            .collect();
        let process_list = NSArray::from_retained_slice(&process_numbers);
        // SAFETY: plain Objective-C initializer and setters called with valid objects.
        let description = unsafe {
            let description = CATapDescription::initStereoMixdownOfProcesses(
                CATapDescription::alloc(),
                &process_list,
            );
            description.setName(&NSString::from_str(name));
            description.setPrivate(true);
            description.setMuteBehavior(mute_behavior);
            description
        };
        // SAFETY: `uid` is read from a live description.
        let uid = unsafe { description.UUID() }.UUIDString().to_string();

        let mut object_id: AudioObjectID = 0;
        // SAFETY: the description is live and `object_id` is a valid out-pointer.
        let status = unsafe { AudioHardwareCreateProcessTap(Some(&description), &mut object_id) };
        ensure!(
            status == 0,
            "creating process tap failed with status {status}"
        );
        Ok(Self { object_id, uid })
    }

    /// Fails unless the tap delivers 32-bit float samples, the only format the
    /// renderer understands.
    pub fn sample_rate(&self) -> Result<f64> {
        let format: StreamFormat = read_value(self.object_id, kAudioTapPropertyFormat)?;
        let format = format.0;
        ensure!(
            format.mFormatID == kAudioFormatLinearPCM
                && format.mFormatFlags & kAudioFormatFlagIsFloat != 0
                && format.mBitsPerChannel == 32,
            "process tap delivers an unsupported sample format"
        );
        Ok(format.mSampleRate)
    }
}

impl Drop for ProcessTap {
    fn drop(&mut self) {
        // SAFETY: `object_id` names a tap this value created and still owns.
        let status = unsafe { AudioHardwareDestroyProcessTap(self.object_id) };
        if status != 0 {
            log::error!("destroying process tap failed with status {status}");
        }
    }
}

#[derive(Clone, Copy)]
struct StreamFormat(AudioStreamBasicDescription);

impl Default for StreamFormat {
    fn default() -> Self {
        Self(AudioStreamBasicDescription {
            mSampleRate: 0.0,
            mFormatID: 0,
            mFormatFlags: 0,
            mBytesPerPacket: 0,
            mFramesPerPacket: 0,
            mBytesPerFrame: 0,
            mChannelsPerFrame: 0,
            mBitsPerChannel: 0,
            mReserved: 0,
        })
    }
}

/// A private device whose input is a process tap and whose output is a real
/// device, so one IO callback can read the tapped audio and write it back out.
pub struct TapOutputDevice {
    object_id: AudioObjectID,
}

impl TapOutputDevice {
    pub fn new(tap: &ProcessTap, output: &OutputDevice, uid: &str, name: &str) -> Result<Self> {
        let output_uid = NSString::from_str(&output.uid()?);

        let sub_device = NSMutableDictionary::<NSString, AnyObject>::new();
        set(&sub_device, kAudioSubDeviceUIDKey, &output_uid);

        let sub_tap = NSMutableDictionary::<NSString, AnyObject>::new();
        set(&sub_tap, kAudioSubTapUIDKey, &NSString::from_str(&tap.uid));
        // The tap and the output device run on different clocks.
        set(
            &sub_tap,
            kAudioSubTapDriftCompensationKey,
            &NSNumber::new_bool(!output.corrects_its_own_drift()),
        );

        let description = NSMutableDictionary::<NSString, AnyObject>::new();
        set(
            &description,
            kAudioAggregateDeviceNameKey,
            &NSString::from_str(name),
        );
        set(
            &description,
            kAudioAggregateDeviceUIDKey,
            &NSString::from_str(uid),
        );
        set(
            &description,
            kAudioAggregateDeviceMainSubDeviceKey,
            &output_uid,
        );
        set(
            &description,
            kAudioAggregateDeviceIsPrivateKey,
            &NSNumber::new_bool(true),
        );
        set(
            &description,
            kAudioAggregateDeviceTapAutoStartKey,
            &NSNumber::new_bool(true),
        );
        set(
            &description,
            kAudioAggregateDeviceSubDeviceListKey,
            &NSArray::from_retained_slice(&[sub_device]),
        );
        set(
            &description,
            kAudioAggregateDeviceTapListKey,
            &NSArray::from_retained_slice(&[sub_tap]),
        );

        let mut object_id: AudioObjectID = 0;
        // SAFETY: NSDictionary is toll-free bridged to CFDictionary, and the
        // dictionary outlives the call.
        let status = unsafe {
            let description = &*Retained::as_ptr(&description).cast::<CFDictionary>();
            AudioHardwareCreateAggregateDevice(description, NonNull::from(&mut object_id))
        };
        ensure!(
            status == 0,
            "creating tap output device failed with status {status}"
        );
        Ok(Self { object_id })
    }

    pub(crate) fn object_id(&self) -> AudioObjectID {
        self.object_id
    }
}

impl Drop for TapOutputDevice {
    fn drop(&mut self) {
        // SAFETY: `object_id` names an aggregate device this value created and still owns.
        let status = unsafe { AudioHardwareDestroyAggregateDevice(self.object_id) };
        if status != 0 {
            log::error!("destroying tap output device failed with status {status}");
        }
    }
}

/// Destroys devices left behind by an earlier run that died without cleaning up.
/// Such a device keeps its tapped app silent. Returns how many were destroyed.
pub fn destroy_orphaned_tap_output_devices(uid_prefix: &str) -> Result<usize> {
    let device_ids: Vec<AudioObjectID> = read_array(
        kAudioObjectSystemObject as AudioObjectID,
        kAudioHardwarePropertyDevices,
    )?;
    let mut destroyed_count = 0;
    for device_id in device_ids {
        let Ok(uid) = read_string(device_id, objc2_core_audio::kAudioDevicePropertyDeviceUID)
        else {
            continue;
        };
        if !uid.starts_with(uid_prefix) {
            continue;
        }
        // SAFETY: the device id was just listed by the audio system.
        let status = unsafe { AudioHardwareDestroyAggregateDevice(device_id) };
        check(status, kAudioHardwarePropertyDevices)
            .with_context(|| format!("destroying orphaned device {uid}"))?;
        destroyed_count += 1;
    }
    Ok(destroyed_count)
}

fn set(
    dictionary: &NSMutableDictionary<NSString, AnyObject>,
    key: &std::ffi::CStr,
    value: &AnyObject,
) {
    let key = NSString::from_str(&key.to_string_lossy());
    // SAFETY: every value stored is an NSString, NSNumber, or NSArray, the
    // property-list types CoreAudio expects in a device description.
    unsafe { dictionary.setObject_forKey(value, objc2::runtime::ProtocolObject::from_ref(&*key)) };
}
