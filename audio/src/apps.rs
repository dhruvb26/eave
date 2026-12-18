//! Turns the audio system's process list into the apps a person would recognize.

use std::collections::{BTreeMap, btree_map::Entry};

use crate::hal::AudioProcess;
use anyhow::Result;
use objc2::{AnyThread as _, rc::Retained};
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSBitmapImageFileType, NSBitmapImageRep, NSRunningApplication,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

const ICON_POINT_SIZE: f64 = 32.0;

/// System services that play and record audio on behalf of an app, by bundle
/// id, with the app each one serves. The system does not report these as
/// working for the app, so without this a call's audio belongs to no app.
const AUDIO_SERVICES: [(&str, &str); 1] = [
    // Carries the voices of FaceTime calls and of phone calls relayed from
    // an iPhone. FaceTime itself only plays the ringing and connecting tones.
    ("com.apple.avconferenced", "com.apple.FaceTime"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioApp {
    /// Process id of the app the person sees, which for browsers and other
    /// multi-process apps differs from the helper process producing the sound.
    pub process_id: i32,
    pub name: String,
    pub bundle_id: Option<String>,
    /// Every audio-system process that plays on this app's behalf.
    pub audio_processes: Vec<AudioProcess>,
    /// Whether any of them is sending audio to an output device right now.
    pub is_playing: bool,
    /// Whether any of them is recording, as during a call.
    pub is_capturing: bool,
}

impl AudioApp {
    /// Identifies the app across launches, for anything remembered about it.
    pub fn settings_key(&self) -> String {
        match &self.bundle_id {
            Some(bundle_id) => bundle_id.clone(),
            None => format!("name:{}", self.name),
        }
    }
}

/// Apps registered with the audio system, playing or not, sorted by name.
pub fn audio_apps() -> Result<Vec<AudioApp>> {
    let own_process_id = std::process::id() as i32;
    let mut apps_by_process_id = BTreeMap::new();

    for process in AudioProcess::all()? {
        // Processes come and go between listing and querying; a vanished one is not an error.
        let Ok(is_playing) = process.is_running_output() else {
            continue;
        };
        let Ok(audio_process_id) = process.process_id() else {
            continue;
        };
        let app_process_id = served_app_process_id(process)
            .unwrap_or_else(|| responsible_process_id(audio_process_id));
        if app_process_id == own_process_id {
            continue;
        }
        let app = match apps_by_process_id.entry(app_process_id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let Some(app) = describe_app(app_process_id, process) else {
                    continue;
                };
                entry.insert(app)
            }
        };
        app.audio_processes.push(process);
        app.is_playing |= is_playing;
        app.is_capturing |= process.is_running_input().unwrap_or(false);
    }

    let mut apps: Vec<AudioApp> = apps_by_process_id.into_values().collect();
    apps.sort_by_key(|app| app.name.to_lowercase());
    Ok(apps)
}

/// PNG data for the app's icon, or `None` if the process has no icon.
pub fn app_icon_png(process_id: i32) -> Option<Vec<u8>> {
    let icon = NSRunningApplication::runningApplicationWithProcessIdentifier(process_id)?.icon()?;
    let mut icon_rect = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(ICON_POINT_SIZE, ICON_POINT_SIZE),
    );
    // SAFETY: `icon_rect` is a live rect; a null context and no hints are documented as valid.
    let icon_bitmap =
        unsafe { icon.CGImageForProposedRect_context_hints(&mut icon_rect, None, None) }?;
    let bitmap_rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &icon_bitmap);
    // SAFETY: an empty properties dictionary carries no values of the wrong type.
    let png_data = unsafe {
        bitmap_rep
            .representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(png_data.to_vec())
}

fn describe_app(app_process_id: i32, process: AudioProcess) -> Option<AudioApp> {
    let running_app = NSRunningApplication::runningApplicationWithProcessIdentifier(app_process_id);
    // A system helper can be an app in name, such as the one that chimes when
    // power is connected, without being one a person would look for here.
    let is_regular_app = running_app
        .as_ref()
        .is_some_and(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular);
    if !is_regular_app && is_system_daemon(process.process_id().ok()?) {
        return None;
    }
    let bundle_id = running_app
        .as_ref()
        .and_then(|app| app.bundleIdentifier())
        .map(|bundle_id| bundle_id.to_string())
        .or_else(|| process.bundle_id().ok().flatten());
    let name = running_app
        .as_ref()
        .and_then(localized_name)
        .or_else(|| name_from_bundle_id(bundle_id.as_deref()?))
        // Command-line players are neither apps nor bundled.
        .or_else(|| executable_name(process.process_id().ok()?))?;
    Some(AudioApp {
        process_id: app_process_id,
        name,
        bundle_id,
        audio_processes: Vec::new(),
        is_playing: false,
        is_capturing: false,
    })
}

fn localized_name(app: &Retained<NSRunningApplication>) -> Option<String> {
    Some(app.localizedName()?.to_string()).filter(|name| !name.is_empty())
}

/// System services such as speech recognition open audio streams of their
/// own; nobody thinks of them as apps whose volume they would set.
fn is_system_daemon(process_id: i32) -> bool {
    let mut path = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is writable for the length passed.
    let length =
        unsafe { libc::proc_pidpath(process_id, path.as_mut_ptr().cast(), path.len() as u32) };
    let Some(path) = usize::try_from(length)
        .ok()
        .and_then(|length| path.get(..length))
    else {
        return false;
    };
    is_system_path(&String::from_utf8_lossy(path))
}

fn is_system_path(path: &str) -> bool {
    const SYSTEM_DIRECTORIES: [&str; 3] = ["/System/", "/usr/libexec/", "/usr/sbin/"];

    SYSTEM_DIRECTORIES
        .iter()
        .any(|directory| path.starts_with(directory))
}

fn executable_name(process_id: i32) -> Option<String> {
    // The kernel truncates process names to this length.
    const MAX_NAME_LENGTH: usize = 32;

    let mut name = [0_u8; MAX_NAME_LENGTH + 1];
    // SAFETY: the buffer is writable for the length passed.
    let length =
        unsafe { libc::proc_name(process_id, name.as_mut_ptr().cast(), name.len() as u32) };
    let name = name.get(..usize::try_from(length).ok()?)?;
    Some(String::from_utf8_lossy(name).into_owned()).filter(|name| !name.is_empty())
}

fn name_from_bundle_id(bundle_id: &str) -> Option<String> {
    bundle_id
        .rsplit('.')
        .next()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// The app a known system audio service is working for, if that app is running.
fn served_app_process_id(process: AudioProcess) -> Option<i32> {
    let service_bundle_id = process.bundle_id().ok()??;
    let (_, app_bundle_id) = AUDIO_SERVICES
        .iter()
        .find(|(service, _)| *service == service_bundle_id)?;
    let running_apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(
        &NSString::from_str(app_bundle_id),
    );
    Some(running_apps.firstObject()?.processIdentifier())
}

/// Resolves a helper process (a browser renderer, an XPC service) to the app it works for.
fn responsible_process_id(process_id: i32) -> i32 {
    type ResponsibleProcessFn = unsafe extern "C" fn(libc::pid_t) -> libc::pid_t;

    // This symbol is private, so it is looked up at runtime: if a macOS release
    // removes it, helpers show up as themselves instead of the app failing to launch.
    // SAFETY: the name is a valid NUL-terminated string.
    let symbol = unsafe {
        libc::dlsym(
            libc::RTLD_DEFAULT,
            c"responsibility_get_pid_responsible_for_pid".as_ptr(),
        )
    };
    if symbol.is_null() {
        return process_id;
    }
    // SAFETY: the symbol has had this signature in every macOS release that ships it.
    let responsible_process_id = unsafe {
        let responsible_process: ResponsibleProcessFn = std::mem::transmute(symbol);
        responsible_process(process_id)
    };
    if responsible_process_id > 0 {
        responsible_process_id
    } else {
        process_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_from_bundle_id_uses_last_component() {
        assert_eq!(
            name_from_bundle_id("com.apple.Music").as_deref(),
            Some("Music")
        );
        assert_eq!(name_from_bundle_id("afplay").as_deref(), Some("afplay"));
        assert_eq!(name_from_bundle_id("com.example."), None);
    }

    #[test]
    fn system_daemons_are_told_apart_by_where_they_live() {
        assert!(is_system_path(
            "/System/Library/PrivateFrameworks/CoreSpeech.framework/corespeechd"
        ));
        assert!(is_system_path("/usr/libexec/audiomxd"));
        assert!(is_system_path("/usr/sbin/systemsoundserverd"));
        assert!(!is_system_path("/usr/bin/afplay"));
        assert!(!is_system_path(
            "/Applications/Spotify.app/Contents/MacOS/Spotify"
        ));
        assert!(!is_system_daemon(std::process::id() as i32));
    }

    #[test]
    fn executable_name_of_this_test_is_known() {
        let name = executable_name(std::process::id() as i32);
        assert!(name.is_some_and(|name| name.starts_with("audio")));
    }

    #[test]
    fn responsible_process_of_this_test_is_a_live_process() {
        assert!(responsible_process_id(std::process::id() as i32) > 0);
    }
}
