//! The mixer's state: which apps are playing, how loud each should be, and the
//! tap sessions that find out and make it so.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use audio::{AudioApp, TapMode, TapSession};
use gpui::{App, AppContext as _, Context, Entity, Image, ImageFormat, Subscription, Task};

use crate::settings::{Appearance, Settings};

/// How often the audio system is asked which apps exist.
const APP_REFRESH_INTERVAL: Duration = Duration::from_millis(250);
/// How often tapped apps are checked for sound. Cheap, so it runs often
/// enough for a pause to show almost at once.
const MEASURE_INTERVAL: Duration = Duration::from_millis(100);
pub const MAX_VOLUME: f32 = 1.0;
const UNCHANGED_VOLUME: f32 = 1.0;
/// Anything quieter is treated as silence: about -80 dB, below audible
/// playback but above the noise some apps emit while paused.
const SILENCE_THRESHOLD: f32 = 0.0001;
/// How long an app may stay silent and still count as playing. Long enough to
/// outlast the zero crossings and brief rests inside music and speech.
const SILENCE_HOLD: Duration = Duration::from_millis(400);
/// How long an app's stream may read as closed before that is believed.
/// Attaching a tap makes the audio system restart the stream, which reads as
/// closed for a moment.
const STREAM_CLOSED_HOLD: Duration = Duration::from_secs(1);
/// A session whose callback has not run for this long while its app has a
/// stream open has stalled. Its app, if controlled, is silent until the
/// session is rebuilt.
const STALL_TIMEOUT: Duration = Duration::from_secs(3);
const SAVE_DELAY: Duration = Duration::from_millis(500);

pub struct Mixer {
    /// Apps that are making sound right now.
    apps: Vec<AudioApp>,
    /// Every app the audio system knows, as of the last refresh.
    registered_apps: Vec<AudioApp>,
    icons_by_process_id: HashMap<i32, Option<Arc<Image>>>,
    settings: Settings,
    /// `None` when settings cannot be stored; volumes then last until quit.
    settings_path: Option<PathBuf>,
    sessions_by_process_id: HashMap<i32, AppSession>,
    /// Apps that could not be tapped, so that the failure is logged once
    /// instead of on every refresh.
    untappable_process_ids: HashSet<i32>,
    /// Whether any tap has delivered sound yet, which proves that audio
    /// capture is permitted and silence from a tap means silence.
    taps_deliver_sound: bool,
    /// When apps whose tap is being rebuilt were last heard, so that a
    /// playing app does not drop out of the list for the length of a rebuild.
    last_heard_before_rebuild: HashMap<i32, Instant>,
    /// Apps whose tap is being created in the background.
    starting_process_ids: HashSet<i32>,
    save_task: Option<Task<()>>,
    _refresh_task: Task<()>,
    _measure_task: Task<()>,
    _quit_subscription: Subscription,
}

struct AppSession {
    tap: TapSession,
    last_peak: f32,
    /// `None` until the tap first delivers sound.
    last_heard_at: Option<Instant>,
    stream_last_open_at: Instant,
    completed_cycles: u64,
    last_cycle_at: Instant,
}

impl AppSession {
    fn new(tap: TapSession, now: Instant) -> Self {
        Self {
            tap,
            last_peak: 0.0,
            last_heard_at: None,
            stream_last_open_at: now,
            completed_cycles: 0,
            last_cycle_at: now,
        }
    }

    fn measure(&mut self, now: Instant) {
        self.last_peak = self.tap.take_input_peak();
        if self.last_peak > SILENCE_THRESHOLD {
            self.last_heard_at = Some(now);
        }
        let completed_cycles = self.tap.completed_cycles();
        if completed_cycles != self.completed_cycles {
            self.completed_cycles = completed_cycles;
            self.last_cycle_at = now;
        }
    }

    fn heard_recently(&self, now: Instant) -> bool {
        self.last_heard_at
            .is_some_and(|last_heard_at| now.duration_since(last_heard_at) <= SILENCE_HOLD)
    }

    fn is_stream_open(&self, now: Instant) -> bool {
        now.duration_since(self.stream_last_open_at) <= STREAM_CLOSED_HOLD
    }

    fn has_stalled(&self, now: Instant) -> bool {
        now.duration_since(self.last_cycle_at) > STALL_TIMEOUT
    }
}

impl Mixer {
    pub fn new(settings: Settings, settings_path: Option<PathBuf>, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let mut mixer = Self {
                apps: Vec::new(),
                registered_apps: Vec::new(),
                icons_by_process_id: HashMap::new(),
                settings,
                settings_path,
                sessions_by_process_id: HashMap::new(),
                untappable_process_ids: HashSet::new(),
                taps_deliver_sound: false,
                last_heard_before_rebuild: HashMap::new(),
                starting_process_ids: HashSet::new(),
                save_task: None,
                _refresh_task: Self::repeat(APP_REFRESH_INTERVAL, Self::refresh_apps, cx),
                _measure_task: Self::repeat(MEASURE_INTERVAL, Self::measure, cx),
                _quit_subscription: cx.on_app_quit(|mixer: &mut Self, _| {
                    // A controlled app stays muted until its session is torn
                    // down, so sessions must not outlive the app.
                    log::info!(
                        "quitting, releasing {} taps",
                        mixer.sessions_by_process_id.len()
                    );
                    mixer.sessions_by_process_id.clear();
                    if mixer.save_task.take().is_some() {
                        mixer.save_now();
                    }
                    async {}
                }),
            };
            mixer.refresh_apps(cx);
            mixer
        })
    }

    pub fn apps(&self) -> &[AudioApp] {
        &self.apps
    }

    pub fn icon(&self, app: &AudioApp) -> Option<Arc<Image>> {
        self.icons_by_process_id.get(&app.process_id)?.clone()
    }

    /// The app's volume, where 1.0 leaves its audio untouched.
    pub fn volume(&self, app: &AudioApp) -> f32 {
        // An app that cannot be tapped plays at full volume whatever was
        // asked for; do not claim otherwise.
        if self.untappable_process_ids.contains(&app.process_id) {
            return UNCHANGED_VOLUME;
        }
        self.settings
            .volumes
            .get(&app.settings_key())
            .copied()
            .unwrap_or(UNCHANGED_VOLUME)
    }

    pub fn is_muted(&self, app: &AudioApp) -> bool {
        !self.untappable_process_ids.contains(&app.process_id)
            && self.settings.muted.contains(&app.settings_key())
    }

    /// Silences the app without forgetting its volume.
    pub fn set_muted(&mut self, app: &AudioApp, is_muted: bool, cx: &mut Context<Self>) {
        if is_muted {
            self.settings.muted.insert(app.settings_key());
        } else {
            self.settings.muted.remove(&app.settings_key());
        }
        self.sync_session(app, Instant::now(), cx);
        self.save_soon(cx);
        cx.notify();
    }

    /// What the app's audio is multiplied by: its volume, or nothing while muted.
    fn output_gain(&self, app: &AudioApp) -> f32 {
        if self.is_muted(app) {
            0.0
        } else {
            self.volume(app)
        }
    }

    /// Changing the volume of a muted app unmutes it, as reaching for the
    /// slider means wanting to hear it.
    pub fn set_volume(&mut self, app: &AudioApp, volume: f32, cx: &mut Context<Self>) {
        let volume = volume.clamp(0.0, MAX_VOLUME);
        self.settings.muted.remove(&app.settings_key());
        if volume == UNCHANGED_VOLUME {
            self.settings.volumes.remove(&app.settings_key());
        } else {
            self.settings.volumes.insert(app.settings_key(), volume);
        }
        self.sync_session(app, Instant::now(), cx);
        self.save_soon(cx);
        cx.notify();
    }

    /// Remembers the choice. It has no bearing on audio, but the mixer is what
    /// writes the settings file, and a second writer would undo its changes.
    pub fn remember_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.settings.appearance = appearance;
        self.save_soon(cx);
    }

    fn repeat(
        interval: Duration,
        mut run: impl FnMut(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |mixer, cx| {
            loop {
                cx.background_executor().timer(interval).await;
                if mixer.update(cx, |mixer, cx| run(mixer, cx)).is_err() {
                    break;
                }
            }
        })
    }

    /// Waits for a pause in changes, so that dragging a slider writes the
    /// file once rather than on every step.
    fn save_soon(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |mixer, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            mixer
                .update(cx, |mixer, _| {
                    mixer.save_task = None;
                    mixer.save_now();
                })
                .ok();
        }));
    }

    fn save_now(&self) {
        let Some(settings_path) = &self.settings_path else {
            return;
        };
        if let Err(error) = self.settings.save(settings_path) {
            log::error!("failed to save settings: {error:#}");
        }
    }

    fn refresh_apps(&mut self, cx: &mut Context<Self>) {
        let registered_apps = match audio::audio_apps() {
            Ok(apps) => apps,
            Err(error) => {
                log::error!("failed to list audio apps: {error:#}");
                return;
            }
        };

        let is_registered = |process_id: &i32| {
            registered_apps
                .iter()
                .any(|app| app.process_id == *process_id)
        };
        self.sessions_by_process_id
            .retain(|process_id, _| is_registered(process_id));
        self.untappable_process_ids.retain(is_registered);
        self.last_heard_before_rebuild
            .retain(|process_id, _| is_registered(process_id));

        let now = Instant::now();
        for app in &registered_apps {
            self.sync_session(app, now, cx);
        }
        self.registered_apps = registered_apps;
        self.update_playing_apps(now, cx);
    }

    fn measure(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        for (process_id, session) in &mut self.sessions_by_process_id {
            session.measure(now);
            self.taps_deliver_sound |= session.last_heard_at.is_some();
            log::trace!(
                "session {process_id}: cycles {}, starved frames {}, peak {:.4}, heard {:?} ago",
                session.completed_cycles,
                session.tap.starved_frames(),
                session.last_peak,
                session
                    .last_heard_at
                    .map(|last_heard_at| now.duration_since(last_heard_at))
            );
        }
        self.update_playing_apps(now, cx);
    }

    fn update_playing_apps(&mut self, now: Instant, cx: &mut Context<Self>) {
        let apps: Vec<AudioApp> = self
            .registered_apps
            .iter()
            .filter(|app| self.is_playing(app, now))
            .cloned()
            .collect();
        if apps == self.apps {
            return;
        }

        self.icons_by_process_id
            .retain(|process_id, _| apps.iter().any(|app| app.process_id == *process_id));
        for app in &apps {
            self.icons_by_process_id
                .entry(app.process_id)
                .or_insert_with(|| {
                    audio::app_icon_png(app.process_id)
                        .map(|png| Arc::new(Image::from_bytes(ImageFormat::Png, png)))
                });
        }
        log::info!(
            "apps playing: {:?}",
            apps.iter().map(|app| app.name.as_str()).collect::<Vec<_>>()
        );
        self.apps = apps;
        cx.notify();
    }

    /// An app keeps its audio stream open for seconds after it pauses, so an
    /// open stream alone is not enough: the app must also be making sound.
    fn is_playing(&self, app: &AudioApp, now: Instant) -> bool {
        // Until some tap has delivered sound there is no telling a silent app
        // from audio capture not being permitted, so an open stream has to
        // do. The same goes for an app that will never be tapped.
        let can_hear_app = self.taps_deliver_sound
            && !app.is_capturing
            && !self.untappable_process_ids.contains(&app.process_id);
        if !can_hear_app {
            return app.is_playing;
        }
        // An app whose tap is not up yet, or has heard nothing, is not
        // playing: apps open streams and leave them silent all the time.
        self.sessions_by_process_id
            .get(&app.process_id)
            .is_some_and(|session| session.is_stream_open(now) && session.heard_recently(now))
    }

    /// Gives the app the tap session it needs: a controlling one once its
    /// volume has been changed, a listening one while its stream is open, and
    /// none otherwise.
    fn sync_session(&mut self, app: &AudioApp, now: Instant, cx: &mut Context<Self>) {
        let volume = self.output_gain(app);
        let mut needs_control = volume != UNCHANGED_VOLUME;
        // An app that is recording is probably in a call. Tapping it only to
        // listen is not worth the risk of disturbing its echo cancellation.
        let may_listen = !app.is_capturing;

        if let Some(session) = self.sessions_by_process_id.get_mut(&app.process_id) {
            if app.is_playing {
                session.stream_last_open_at = now;
            } else {
                // The callback only runs while the app has a stream open, so
                // its silence while the app is idle is not a stall.
                session.last_cycle_at = now;
            }
            // Handing a controlled app back to normal playback would click, so
            // it stays controlled even when its volume returns to unchanged.
            needs_control |= session.tap.is_controlling();
            let is_needed = needs_control || (may_listen && session.is_stream_open(now));
            let has_stalled = session.has_stalled(now);
            if has_stalled {
                log::warn!("tap on {} stalled; rebuilding it", app.name);
            }
            if is_needed
                && !has_stalled
                && session.tap.is_controlling() == needs_control
                && session.tap.is_current(&app.audio_processes)
            {
                session.tap.set_volume(volume);
                return;
            }
            // Not needed, stalled, the wrong kind, or made stale by a new
            // helper process, a different output device or a new sample rate.
            let last_heard_at = session.last_heard_at;
            self.sessions_by_process_id.remove(&app.process_id);
            if !is_needed {
                return;
            }
            if let Some(last_heard_at) = last_heard_at {
                self.last_heard_before_rebuild
                    .insert(app.process_id, last_heard_at);
            }
        } else if !needs_control
            && (!app.is_playing
                || !may_listen
                || self.untappable_process_ids.contains(&app.process_id))
        {
            return;
        }

        let mode = if needs_control {
            TapMode::Control { volume }
        } else {
            TapMode::Listen
        };
        self.start_session(app, mode, cx);
    }

    /// Creates the tap off the main thread: the first tap makes macOS ask for
    /// permission to capture audio, and creation does not return until the
    /// person has answered.
    fn start_session(&mut self, app: &AudioApp, mode: TapMode, cx: &mut Context<Self>) {
        let process_id = app.process_id;
        if !self.starting_process_ids.insert(process_id) {
            return;
        }
        let app = app.clone();
        cx.spawn(async move |mixer, cx| {
            let processes = app.audio_processes.clone();
            let started = cx
                .background_spawn(async move { TapSession::start(process_id, &processes, mode) })
                .await;
            mixer
                .update(cx, |mixer, cx| {
                    mixer.starting_process_ids.remove(&process_id);
                    match started {
                        Ok(tap) => {
                            log::info!("tapping {}: {mode:?}", app.name);
                            // The volume may have moved on while the tap was being created.
                            tap.set_volume(mixer.output_gain(&app));
                            let mut session = AppSession::new(tap, Instant::now());
                            session.last_heard_at =
                                mixer.last_heard_before_rebuild.remove(&process_id);
                            mixer.sessions_by_process_id.insert(process_id, session);
                        }
                        Err(error) => {
                            log::error!("failed to tap {} ({mode:?}): {error:#}", app.name);
                            mixer.untappable_process_ids.insert(process_id);
                        }
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }
}
