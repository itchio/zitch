//! The butlerd conversation, on its own threads. The interface sends
//! [`Command`]s and polls [`Event`]s; nothing here blocks a frame.
//!
//! Installs go through butler's download queue the way the itch app does
//! it: `Install.Queue` records the download, one long-lived
//! `Downloads.Drive` call works the queue and reports progress, and
//! `Downloads.Discard` cancels. butler then owns staging folders, resume
//! after a restart, and ordering.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

use crate::butlerd::types::{
    AcceptLicenseResult, AllowSandboxSetupResult, AnyNotification, AnyServerRequest,
    CavesGetSettingsParams, CheckUpdateParams, Code, CollectionGamesFilters, DownloadReason,
    DownloadsClearFinishedParams, DownloadsDiscardParams, DownloadsDriveCancelParams,
    DownloadsDriveParams, DownloadsListParams, DownloadsRetryParams, ExternalLaunchResult,
    ExternalLaunchWaitResult, FetchCaveParams, FetchCavesParams, FetchCollectionGamesParams,
    FetchGameUploadsParams, FetchProfileCollectionsParams, FetchProfileOwnedKeysParams,
    InstallLocationsAddParams, InstallLocationsListParams, InstallQueueParams,
    LaunchExternalParams, LaunchInspectParams, LaunchParams, LogLevel,
    NetworkSetSimulateOfflineParams, PickManifestActionResult, PrereqsFailedResult,
    ProfileForgetParams, ProfileListParams, ProfileLoginWithAPIKeyParams,
    ProfileLoginWithDeviceCancelParams, ProfileLoginWithDeviceParams,
    ProfileLoginWithDeviceRequestDeviceInfoResult, ProfileLoginWithDeviceResult,
    ProfileUseSavedLoginParams, SearchLocalKind, SearchLocalParams, ShellLaunchResult,
    URLLaunchResult, UninstallPerformParams, Upload, VersionGetParams, VersionGetResult,
};
use crate::butlerd::{Cancel, Client, Daemon, Incoming, is_offline, rpc_code};
use crate::handheld::LaunchChoice;
use crate::model::{
    Cave, Collection, CollectionGames, Download, DownloadProgress, Game, GameUpdate, LaunchFailure,
    Launched, Profile, Prompt, PromptOrigin, UploadExt, UserExt, game_price,
};
use crate::playable::{
    CollectionFilter, UploadDetail, scans_decide, upload_detail, upload_platform_names,
    upload_runs_here,
};
use crate::report::{Report, Run, Strategy};

pub struct Config {
    pub butler: PathBuf,
    pub dbpath: PathBuf,
    /// Used for `Profile.LoginWithAPIKey` when no saved profile exists.
    pub api_key: Option<String>,
    /// A saved profile to use instead of the most recent one.
    pub profile_id: Option<i64>,
    /// The itch.io API butler talks to.
    pub api_url: String,
    /// Where games go when the database has no install location yet.
    pub install_dir: PathBuf,
    /// Where butler keeps prerequisite installers (DirectX, .NET, ...).
    pub prereqs_dir: PathBuf,
    /// Start butler with `--low-power`. Only for a butler we ship, since
    /// one older than the flag refuses to start with it.
    pub low_power: bool,
    /// Have butler fail every network call, to look at the offline state.
    pub simulate_offline: bool,
}

/// The most games a search returns, butler's own maximum.
pub const SEARCH_LIMIT: usize = 100;

pub enum Command {
    Install {
        game: Box<Game>,
    },
    /// Drop a game from the install queue unless it has reached butler.
    SkipInstall {
        game_id: i64,
    },
    /// The next page of a collection's games.
    CollectionPage {
        collection_id: i64,
        cursor: String,
    },
    /// Every game in each collection that passes `filter`, from butler's
    /// own query, so the answer covers pages not fetched yet. Answered one
    /// [`Event::CollectionFiltered`] per collection, carrying `ask`.
    CollectionsFiltered {
        filter: CollectionFilter,
        ask: u64,
        collection_ids: Vec<i64>,
    },
    /// The collections on screen, refetched first while a sync is
    /// refreshing collections.
    CollectionsWanted(Vec<i64>),
    /// The library's games whose titles match `query`, best first, up to
    /// [`SEARCH_LIMIT`]. Answered with `ask`.
    Search {
        query: String,
        ask: u64,
    },
    /// Discard a queued, running, or failed download. With `confirm`, the
    /// game's title, the user is asked first and [`Event::Discarding`] says
    /// they agreed.
    Discard {
        download_id: String,
        confirm: Option<String>,
    },
    Retry {
        download_id: String,
    },
    /// Drop finished downloads, done or failed, from butler's queue.
    ClearFinished,
    /// Asks first; the title names the game in the question.
    Uninstall {
        cave_id: String,
        title: String,
    },
    Launch {
        cave_id: String,
    },
    /// Kill a running game by ending its launch call.
    QuitGame {
        cave_id: String,
    },
    /// Queue an update butler reported; the first choice is the one taken.
    Update {
        update: Box<GameUpdate>,
    },
    /// Check for updates now, on the user's request, and say what came of it.
    CheckUpdates,
    /// Refetch the owned list and collections whether or not butler thinks
    /// its cache is stale, and check for updates on the way.
    RefreshLibrary,
    /// The user's pick for a [`Event::Prompt`], or `None` when dismissed.
    Answer {
        prompt: u64,
        choice: Option<usize>,
    },
    /// A fresh sign-in code in place of the one on screen.
    RetryLogin,
    /// Whether the sign-in reports what device this is.
    SetShareDeviceInfo(bool),
    /// Forget the saved login and go back to the sign-in page.
    ChangeUser,
    /// Send a compatibility report, in the background.
    Report(Box<Report>),
    Shutdown,
}

pub enum Event {
    /// A one-line description of what the backend is doing.
    Status(String),
    /// butler's short version, like `v15.20.0`, or `head 2e450f1` for a
    /// build off the head channel.
    ButlerVersion(String),
    /// Nothing to sign in with: show this URL as a QR code, with the
    /// code the phone's page asks the user to compare, until
    /// [`Event::SignedIn`].
    LoginRequired {
        url: String,
        user_code: String,
    },
    /// The sign-in stopped; the page shows why and offers to start over.
    LoginFailed(String),
    SignedIn(Profile),
    /// The profile is gone; a new sign-in follows.
    SignedOut,
    OwnedGames(Vec<Arc<Game>>),
    /// The profile's collections with their games, in butler's order.
    Collections(Vec<CollectionGames>),
    CollectionsFailed(String),
    /// A fresh copy of one collection's first page, after
    /// [`Event::Collections`] marked it refreshing.
    CollectionRefreshed(CollectionGames),
    /// A background sync started or ended.
    Syncing(bool),
    /// A background refresh failed for a reason other than being offline.
    /// What is on screen came from the cache and stays; the loop retries.
    SyncFailed(String),
    CollectionPage {
        collection_id: i64,
        games: Vec<Arc<Game>>,
        next_cursor: Option<String>,
    },
    CollectionPageFailed {
        collection_id: i64,
        error: String,
    },
    CollectionFiltered {
        filter: CollectionFilter,
        ask: u64,
        collection_id: i64,
        games: Vec<Arc<Game>>,
    },
    /// Filtered queries that failed, so those rows stop waiting on them.
    CollectionsFilterFailed {
        filter: CollectionFilter,
        ask: u64,
        collection_ids: Vec<i64>,
    },
    SearchResults {
        ask: u64,
        query: String,
        games: Vec<Arc<Game>>,
    },
    SearchFailed {
        ask: u64,
    },
    /// Every installed game known to this database.
    Caves(Vec<Cave>),
    /// The whole download queue, after anything changed it.
    Downloads(Vec<Download>),
    DownloadProgress {
        download_id: String,
        progress: DownloadProgress,
    },
    DownloadFinished(Download),
    DownloadErrored(Download),
    /// Queueing the install never produced a download.
    InstallFailed {
        game_id: i64,
        error: String,
    },
    /// The user backed out of the upload picker.
    InstallDeclined {
        game_id: i64,
    },
    /// The user confirmed a cancel and the discard is under way.
    Discarding {
        download_id: String,
    },
    /// The download stays in the queue as it was.
    DiscardFailed {
        download_id: String,
        error: String,
    },
    UninstallFinished {
        result: Result<(), String>,
    },
    /// The game process is up.
    LaunchRunning,
    /// The `Launch` call returned; the game has exited or never started.
    /// `run` is what was seen of the game, when it was launched.
    LaunchFinished {
        cave_id: String,
        outcome: Launched,
        run: Option<Run>,
    },
    /// The update check the user asked for did not finish.
    UpdateCheckFailed(String),
    /// A compatibility report reached itch.io, or why it did not.
    ReportSent {
        game_id: i64,
        result: Result<(), String>,
    },
    /// Updates butler found for installed games, one per cave.
    Updates(Vec<GameUpdate>),
    /// A question to show until [`Event::PromptClosed`] or an answer.
    Prompt(Prompt),
    PromptClosed(u64),
    /// Whether butler can reach itch.io. Starts unknown and is reported once
    /// the first network call settles, then whenever it changes.
    Online(bool),
    Error(String),
}

/// The current daemon, replaced when it has to be restarted. Everything
/// that opens a connection goes through here so it finds the live one.
type Link = Arc<Mutex<Arc<Daemon>>>;

fn current(link: &Link) -> Arc<Daemon> {
    Arc::clone(&link.lock().unwrap_or_else(|p| p.into_inner()))
}

fn connect(link: &Link) -> Result<Client> {
    Client::connect(&current(link))
}

/// How often to look for the network again while offline.
const PROBE_EVERY: Duration = Duration::from_secs(60);
/// How often to ask itch.io for updates while online. The itch app's
/// intended cadence.
const UPDATE_EVERY: Duration = Duration::from_secs(30 * 60);
/// How long to wait before trying to start butler again after it died.
const RESPAWN_DELAY: Duration = Duration::from_secs(5);
/// How often the session loop looks at butler's health and its timers
/// when no command arrives; commands wake it at once.
const IDLE_TICK: Duration = Duration::from_secs(1);

/// Repaints the window when the backend has news. egui only repaints on
/// input, so without this a reply would sit unseen until the mouse moved.
#[derive(Clone, Default)]
pub struct Waker(Arc<Mutex<Option<egui::Context>>>);

impl Waker {
    pub fn attach(&self, ctx: &egui::Context) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(ctx.clone());
    }

    pub fn wake(&self) {
        if let Some(ctx) = self.0.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            ctx.request_repaint();
        }
    }
}

pub struct Backend {
    commands: mpsc::Sender<Command>,
    events: mpsc::Receiver<Event>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Backend {
    pub fn spawn(config: Config, waker: Waker) -> Self {
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("zitch-backend".into())
            .spawn(move || {
                let emit = Emitter {
                    events: event_tx,
                    waker,
                };
                if let Err(error) = run(config, &emit, command_rx) {
                    log::error!("{error:#}");
                    emit.send(Event::Error(format!("{error:#}")));
                }
            })
            .expect("spawning backend thread");
        Self {
            commands: command_tx,
            events: event_rx,
            thread: Some(thread),
        }
    }

    pub fn poll(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn shutdown(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Clone)]
struct Emitter {
    events: mpsc::Sender<Event>,
    waker: Waker,
}

impl Emitter {
    fn send(&self, event: Event) {
        let _ = self.events.send(event);
        self.waker.wake();
    }

    fn status(&self, text: impl Into<String>) {
        let text = text.into();
        log::info!("{text}");
        self.send(Event::Status(text));
    }
}

/// A head build's short version is just `head`; the ref in the long one
/// says which.
fn butler_version_label(version: &VersionGetResult) -> String {
    let short = version.version.as_str();
    if short != "head" {
        return short.to_string();
    }
    match version.version_string.split("ref ").nth(1) {
        Some(sha) if sha.len() >= 7 && sha.is_char_boundary(7) => format!("head {}", &sha[..7]),
        _ => short.to_string(),
    }
}

impl Config {
    fn spawn_daemon(&self) -> Result<(Daemon, Client)> {
        let daemon = Daemon::spawn(&self.butler, &self.dbpath, &self.api_url, self.low_power)?;
        let client = Client::connect(&daemon)?;
        // Apply daemon-wide settings before other workers can connect.
        if self.simulate_offline {
            client.call(NetworkSetSimulateOfflineParams { enabled: true })?;
            log::info!("butler is simulating being offline");
        }
        Ok((daemon, client))
    }
}

fn run(config: Config, emit: &Emitter, commands: mpsc::Receiver<Command>) -> Result<()> {
    emit.status("Starting butler");
    let (daemon, mut client) = config.spawn_daemon()?;
    let link: Link = Arc::new(Mutex::new(Arc::new(daemon)));
    emit.status(format!(
        "Connected to butlerd at {}",
        current(&link).address
    ));
    match client.call(VersionGetParams {}) {
        Ok(version) => {
            let label = butler_version_label(&version);
            crate::device_info::set_butler_version(&label);
            emit.send(Event::ButlerVersion(label));
        }
        Err(error) => log::warn!("butler version: {error:#}"),
    }

    let config = Arc::new(config);
    // Saved logins and the API key are for the first sign-in only; after
    // "Change user" the page is the point.
    let mut saved = true;
    loop {
        let profile = match saved.then(|| sign_in(&client, &config, emit)).transpose()? {
            Some(Some(profile)) => profile,
            _ => match await_login(&link, &client, emit, &commands) {
                Some(profile) => profile,
                None => return Ok(()),
            },
        };
        match session(&config, &link, &mut client, emit, &commands, profile)? {
            SessionEnd::Shutdown => return Ok(()),
            SessionEnd::ChangeUser => {
                saved = false;
                emit.send(Event::SignedOut);
            }
        }
    }
}

/// Why a signed-in session ended.
enum SessionEnd {
    Shutdown,
    /// The profile was forgotten; sign in again.
    ChangeUser,
}

/// Everything done as one profile, from loading its library until the app
/// shuts down or the user changes account.
fn session(
    config: &Arc<Config>,
    link: &Link,
    client: &mut Client,
    emit: &Emitter,
    commands: &mpsc::Receiver<Command>,
    profile: Profile,
) -> Result<SessionEnd> {
    let name = profile.user.as_ref().map_or("?", UserExt::name);
    emit.status(format!("Signed in as {name}"));
    emit.send(Event::SignedIn(profile.clone()));

    emit.status("Loading library");
    // butler answers from its cache, so this works offline too. A profile
    // this database has never fetched has nothing cached, so the library
    // shows as loading until the sync brings it.
    let (games, stale) = owned_games(client, profile.id, false)?;
    let owned_held = games.is_empty() && stale;
    if owned_held {
        emit.status("Fetching your library");
    } else {
        emit.send(Event::OwnedGames(games));
        emit.status("Library loaded");
    }
    refresh_caves(client, emit);
    refresh_downloads(client, emit);

    let stopping = Arc::new(AtomicBool::new(false));
    let driver = spawn_driver(Arc::clone(link), emit.clone(), Arc::clone(&stopping));
    let prompts = Prompts::default();
    let installer = spawn_installer(
        Arc::clone(link),
        emit.clone(),
        Arc::clone(config),
        prompts.clone(),
    );
    let sync = Sync {
        profile_id: profile.id,
        link: Arc::clone(link),
        online: Arc::new(AtomicBool::new(true)),
        owned_held: Arc::new(AtomicBool::new(owned_held)),
        collections_loaded: Arc::new(AtomicBool::new(false)),
        collections_held: Arc::new(AtomicBool::new(false)),
        collections_stale: Arc::new(AtomicBool::new(false)),
        collections_forced: Arc::new(AtomicBool::new(false)),
        collections_wanted: Arc::default(),
        retry: Arc::new(AtomicBool::new(false)),
        running: Arc::default(),
        again: Arc::default(),
    };
    sync.spawn(link, emit);
    let mut session = Session {
        config,
        link,
        client,
        emit,
        commands,
        profile,
        prompts,
        launches: Launches::default(),
        installer,
        sync,
        next_probe: Instant::now() + PROBE_EVERY,
        next_update_check: Instant::now() + UPDATE_EVERY,
    };
    let end = session.run();

    // An op thread waiting on a question has no one left to answer it.
    session.prompts.close_all();
    stopping.store(true, Ordering::Relaxed);
    if let Err(error) = session.client.call(DownloadsDriveCancelParams {}) {
        log::debug!("stopping the download driver: {error:#}");
    }
    let _ = driver.join();
    Ok(end)
}

/// What one signed-in profile's loop shares with the work it starts.
struct Session<'a> {
    config: &'a Arc<Config>,
    link: &'a Link,
    client: &'a mut Client,
    emit: &'a Emitter,
    commands: &'a mpsc::Receiver<Command>,
    profile: Profile,
    prompts: Prompts,
    launches: Launches,
    installer: Installer,
    sync: Sync,
    next_probe: Instant,
    next_update_check: Instant,
}

impl Session<'_> {
    /// Takes commands until the app shuts down or the user signs out,
    /// bringing butler back whenever it dies.
    fn run(&mut self) -> SessionEnd {
        loop {
            if let Some(end) = self.revive_butler() {
                return end;
            }
            self.tick();
            match self.commands.recv_timeout(IDLE_TICK) {
                Ok(Command::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return SessionEnd::Shutdown;
                }
                Ok(Command::ChangeUser) => {
                    self.sign_out();
                    return SessionEnd::ChangeUser;
                }
                Ok(command) => self.handle(command),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            for incoming in self.client.poll() {
                log_incoming(self.client, incoming);
            }
        }
    }

    /// Runs a butlerd call on its own connection and thread; see
    /// [`spawn_op`].
    fn op<F, E>(&self, name: String, fail: E, op: F)
    where
        F: FnOnce(&Client, &Emitter) -> Result<()> + Send + 'static,
        E: Fn(anyhow::Error) -> Event + Send + std::marker::Sync + 'static,
    {
        spawn_op(name, Arc::clone(self.link), self.emit.clone(), fail, op);
    }

    /// Anything can take butler down: the kernel's memory killer on a
    /// small device, a crash, a firmware reaping background processes.
    /// Brings it back when it has gone, pausing between tries. Returns
    /// how the session ends when shutdown comes while waiting.
    fn revive_butler(&mut self) -> Option<SessionEnd> {
        if current(self.link).alive() {
            return None;
        }
        self.emit.status("butler exited; restarting");
        loop {
            match self.config.spawn_daemon() {
                Ok((daemon, client)) => {
                    *self.link.lock().unwrap_or_else(|p| p.into_inner()) = Arc::new(daemon);
                    *self.client = client;
                    break;
                }
                Err(error) => {
                    self.emit
                        .send(Event::Error(format!("restarting butler: {error:#}")));
                    if wait_to_retry(self.commands, &self.launches) {
                        return Some(SessionEnd::Shutdown);
                    }
                }
            }
        }
        if let Err(error) = self.client.call(ProfileUseSavedLoginParams {
            profile_id: self.profile.id,
        }) {
            log::warn!("signing in again: {error:#}");
        }
        self.emit.status("butler restarted");
        refresh_caves(self.client, self.emit);
        refresh_downloads(self.client, self.emit);
        // Whatever the old daemon was checking died with it.
        self.sync.spawn(self.link, self.emit);
        None
    }

    /// The timed work: probing for the network while offline, and the
    /// periodic update check.
    fn tick(&mut self) {
        let sync = &self.sync;
        if sync.again.load(Ordering::Relaxed) && !sync.running.load(Ordering::Relaxed) {
            sync.again.store(false, Ordering::Relaxed);
            sync.spawn(self.link, self.emit);
        }
        let due = !sync.online.load(Ordering::Relaxed) || sync.retry.load(Ordering::Relaxed);
        if due && Instant::now() >= self.next_probe {
            sync.spawn(self.link, self.emit);
            self.next_probe = Instant::now() + PROBE_EVERY;
        }
        if Instant::now() >= self.next_update_check {
            self.next_update_check = Instant::now() + UPDATE_EVERY;
            // The sync pass checks on its own once the network is back.
            if sync.online.load(Ordering::Relaxed) {
                self.check_updates(|error| Event::SyncFailed(format!("{error:#}")));
            }
        }
    }

    fn sign_out(&mut self) {
        self.emit.status("Signing out");
        if let Err(error) = self.client.call(ProfileForgetParams {
            profile_id: self.profile.id,
        }) {
            log::warn!("forgetting profile {}: {error:#}", self.profile.id);
        }
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Shutdown | Command::ChangeUser => {}
            Command::Install { game } => self.installer.push(game),
            Command::SkipInstall { game_id } => self.installer.skip(game_id),
            Command::CollectionPage {
                collection_id,
                cursor,
            } => self.collection_page(collection_id, cursor),
            Command::CollectionsFiltered {
                filter,
                ask,
                collection_ids,
            } => self.collections_filtered(filter, ask, collection_ids),
            Command::Search { query, ask } => self.search(query, ask),
            Command::Discard {
                download_id,
                confirm: None,
            } => discard(self.client, self.emit, download_id),
            Command::Discard {
                download_id,
                confirm: Some(title),
            } => self.discard_after_asking(download_id, title),
            Command::Retry { download_id } => {
                if let Err(error) = self.client.call(DownloadsRetryParams { download_id }) {
                    self.emit.send(Event::Error(format!(
                        "Couldn't retry the download: {error:#}"
                    )));
                }
                refresh_downloads(self.client, self.emit);
            }
            Command::ClearFinished => {
                if let Err(error) = self.client.call(DownloadsClearFinishedParams {}) {
                    self.emit.send(Event::Error(format!(
                        "Couldn't clear finished downloads: {error:#}"
                    )));
                }
                refresh_downloads(self.client, self.emit);
            }
            Command::Uninstall { cave_id, title } => self.uninstall(cave_id, title),
            Command::Launch { cave_id } => self.launch(cave_id),
            Command::Report(report) => self.report(*report),
            Command::QuitGame { cave_id } => {
                self.launches.quit(&cave_id);
            }
            Command::CollectionsWanted(ids) => {
                *self
                    .sync
                    .collections_wanted
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = ids;
            }
            Command::RefreshLibrary => {
                self.sync.collections_forced.store(true, Ordering::Relaxed);
                self.next_update_check = Instant::now() + UPDATE_EVERY;
                self.emit.status("Refreshing library");
                self.sync.spawn(self.link, self.emit);
            }
            Command::CheckUpdates => {
                self.next_update_check = Instant::now() + UPDATE_EVERY;
                self.check_updates(|error| Event::UpdateCheckFailed(format!("{error:#}")));
            }
            Command::Update { update } => self.update(*update),
            Command::Answer { prompt, choice } => self.prompts.answer(prompt, choice),
            // Only the sign-in page sends these, and that page is gone.
            Command::RetryLogin | Command::SetShareDeviceInfo(_) => {}
        }
    }

    fn collection_page(&self, collection_id: i64, cursor: String) {
        let profile_id = self.profile.id;
        self.op(
            format!("collection-{collection_id}"),
            move |error| Event::CollectionPageFailed {
                collection_id,
                error: format!("{error:#}"),
            },
            move |client, emit| {
                let page = collection_page(client, profile_id, collection_id, Some(cursor), None)?;
                emit.send(Event::CollectionPage {
                    collection_id,
                    games: page.0,
                    next_cursor: page.1,
                });
                Ok(())
            },
        );
    }

    fn collections_filtered(&self, filter: CollectionFilter, ask: u64, collection_ids: Vec<i64>) {
        let profile_id = self.profile.id;
        // Not reaching butler at all fails every collection asked.
        let all = collection_ids.clone();
        let failed_filter = filter.clone();
        self.op(
            "collections-filtered".into(),
            move |error| {
                log::warn!("filtering collections: {error:#}");
                Event::CollectionsFilterFailed {
                    filter: failed_filter.clone(),
                    ask,
                    collection_ids: all.clone(),
                }
            },
            move |client, emit| {
                let query = filter.to_butler();
                for collection_id in collection_ids {
                    match filtered_games(client, profile_id, collection_id, &query) {
                        Ok(games) => emit.send(Event::CollectionFiltered {
                            filter: filter.clone(),
                            ask,
                            collection_id,
                            games,
                        }),
                        Err(error) => {
                            log::warn!("filtering collection {collection_id}: {error:#}");
                            emit.send(Event::CollectionsFilterFailed {
                                filter: filter.clone(),
                                ask,
                                collection_ids: vec![collection_id],
                            });
                        }
                    }
                }
                Ok(())
            },
        );
    }

    fn search(&self, query: String, ask: u64) {
        let profile_id = self.profile.id;
        self.op(
            "search".into(),
            move |error| {
                log::warn!("searching: {error:#}");
                Event::SearchFailed { ask }
            },
            move |client, emit| {
                let found = client.call(SearchLocalParams {
                    profile_id,
                    query: query.clone(),
                    types: Some(vec![SearchLocalKind::Games]),
                    limit: Some(SEARCH_LIMIT as i64),
                })?;
                emit.send(Event::SearchResults {
                    ask,
                    query,
                    games: found.games.into_iter().map(Arc::new).collect(),
                });
                Ok(())
            },
        );
    }

    fn discard_after_asking(&self, download_id: String, title: String) {
        let prompts = self.prompts.clone();
        self.op(
            format!("discard-{download_id}"),
            {
                let download_id = download_id.clone();
                move |error| Event::DiscardFailed {
                    download_id: download_id.clone(),
                    error: format!("{error:#}"),
                }
            },
            move |client, emit| {
                // Keep comes first so a reflex press keeps the download.
                let confirmed = prompts.ask(
                    emit,
                    &format!("Cancel downloading {title}?"),
                    "What has downloaded so far is thrown away.",
                    &["Keep downloading", "Cancel download"],
                ) == Some(1);
                if confirmed {
                    emit.send(Event::Discarding {
                        download_id: download_id.clone(),
                    });
                    discard(client, emit, download_id);
                }
                Ok(())
            },
        );
    }

    fn uninstall(&self, cave_id: String, title: String) {
        let prompts = self.prompts.clone();
        self.op(
            format!("uninstall-{cave_id}"),
            |error| Event::UninstallFinished {
                result: Err(format!("{error:#}")),
            },
            move |client, emit| {
                // Cancel comes first so a reflex press keeps the game.
                let confirmed = prompts.ask(
                    emit,
                    &format!("Uninstall {title}?"),
                    "Removes the installed files. Anything the game saved elsewhere stays.",
                    &["Cancel", "Uninstall"],
                ) == Some(1);
                if !confirmed {
                    return Ok(());
                }
                client.call(UninstallPerformParams {
                    cave_id: cave_id.clone(),
                    hard: None,
                })?;
                emit.send(Event::UninstallFinished { result: Ok(()) });
                refresh_caves(client, emit);
                Ok(())
            },
        );
    }

    fn launch(&self, cave_id: String) {
        if self.launches.any() {
            self.emit.send(Event::LaunchFinished {
                cave_id,
                outcome: Launched::Failed(LaunchFailure {
                    message: "another game is still running".into(),
                    log: Vec::new(),
                }),
                run: None,
            });
            return;
        }
        crate::handheld::begin();
        self.launches.begin(&cave_id);
        let config = Arc::clone(self.config);
        let prompts = self.prompts.clone();
        let launches = self.launches.clone();
        let link = Arc::clone(self.link);
        let profile_id = self.profile.id;
        self.op(
            format!("launch-{cave_id}"),
            {
                let cave_id = cave_id.clone();
                move |error| Event::LaunchFinished {
                    cave_id: cave_id.clone(),
                    outcome: Launched::Failed(launch_failure(&error)),
                    run: None,
                }
            },
            move |client, emit| {
                // Every way out undoes what starting did.
                let finish = |emit: &Emitter, outcome: Launched, run: Option<Run>| {
                    launches.forget(&cave_id);
                    crate::handheld::game_ended();
                    emit.send(Event::LaunchFinished {
                        cave_id: cave_id.clone(),
                        outcome,
                        run,
                    });
                };
                let (target, name) = match plan_launch(client, &prompts, &cave_id, emit) {
                    Ok(Plan::Launch { target, name }) => (target, name),
                    Ok(Plan::Cancelled) => {
                        finish(emit, Launched::Cancelled, None);
                        return Ok(());
                    }
                    Err(failure) => {
                        finish(emit, Launched::Failed(failure), None);
                        return Ok(());
                    }
                };
                let quit = launches.track(&cave_id, client)?;
                let (result, run) = launch(
                    client,
                    &config,
                    &prompts,
                    profile_id,
                    &cave_id,
                    target.as_ref(),
                    &name,
                    emit,
                    &quit,
                );
                // Desktop quits close the connection. Handhelds finish the
                // wait callback on the same connection after stopping the game.
                if client.is_closed() || quit.load(Ordering::Relaxed) {
                    if let Ok(fresh) = connect(&link) {
                        refresh_caves(&fresh, emit);
                    }
                } else {
                    refresh_caves(client, emit);
                }
                let outcome = match result {
                    Err(failure) if !quit.load(Ordering::Relaxed) => {
                        log::warn!("launch failed: {}", failure.message);
                        for line in &failure.log {
                            log::warn!("  {line}");
                        }
                        Launched::Failed(failure)
                    }
                    _ => Launched::Ran,
                };
                finish(emit, outcome, (run != Run::default()).then_some(run));
                Ok(())
            },
        );
    }

    /// Sends a compatibility report on its own thread; it talks to
    /// itch.io, not butler.
    fn report(&self, report: Report) {
        let config = Arc::clone(self.config);
        let profile_id = self.profile.id;
        let game_id = report.game_id;
        let thread_emit = self.emit.clone();
        let spawned = std::thread::Builder::new()
            .name("report".into())
            .spawn(move || {
                let emit = thread_emit;
                let key = match &config.api_key {
                    Some(key) => Ok(key.clone()),
                    None => crate::report::saved_api_key(&config.dbpath, profile_id),
                };
                let sent = key.and_then(|key| crate::report::send(&config.api_url, &key, &report));
                if let Err(error) = &sent {
                    log::warn!("compatibility report not sent: {error:#}");
                }
                emit.send(Event::ReportSent {
                    game_id,
                    result: sent.map_err(|e| format!("{e:#}")),
                });
            });
        if let Err(error) = spawned {
            self.emit.send(Event::ReportSent {
                game_id,
                result: Err(format!("starting the report thread: {error}")),
            });
        }
    }

    /// Checks for updates on its own connection; `fail` says how a
    /// failure is reported, since a timed check and one the user asked
    /// for read differently.
    fn check_updates<E>(&self, fail: E)
    where
        E: Fn(anyhow::Error) -> Event + Send + std::marker::Sync + 'static,
    {
        self.op("update-check".into(), fail, |client, emit| {
            check_updates(client, emit).map(|_| ())
        });
    }

    fn update(&mut self, update: GameUpdate) {
        if update.direct {
            if let Err(error) = queue_update(self.client, &update, 0) {
                log::error!("{error:#}");
                self.emit.send(Event::Error(format!("{error:#}")));
            }
            refresh_downloads(self.client, self.emit);
        } else {
            // Indirect updates are butler's guesses, so the user picks.
            // Asking blocks on the answer, which arrives through the loop.
            let prompts = self.prompts.clone();
            self.op(
                format!("update-{}", update.cave_id),
                |error| Event::Error(format!("{error:#}")),
                move |client, emit| {
                    if let Some(choice) = pick_update(client, &prompts, emit, &update) {
                        queue_update(client, &update, choice)?;
                        refresh_downloads(client, emit);
                    }
                    Ok(())
                },
            );
        }
    }
}

/// Pauses before another go at bringing butler back. True when the app is
/// shutting down instead.
fn wait_to_retry(commands: &mpsc::Receiver<Command>, launches: &Launches) -> bool {
    match commands.recv_timeout(RESPAWN_DELAY) {
        Ok(Command::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => true,
        Ok(Command::QuitGame { cave_id }) => {
            launches.quit(&cave_id);
            false
        }
        _ => false,
    }
}

/// Keeps one `Downloads.Drive` call up for the life of the process, on its
/// own connection so its notifications are unambiguous. butler works the
/// queue inside that call and idles when it is empty.
fn spawn_driver(
    link: Link,
    emit: Emitter,
    stopping: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("downloads-driver".into())
        .spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                let client = match connect(&link) {
                    Ok(client) => client,
                    Err(error) => {
                        log::warn!("download driver: {error:#}");
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                };
                let result = client.call_streaming(DownloadsDriveParams {}, |incoming| {
                    drive_incoming(&client, &emit, incoming);
                });
                if stopping.load(Ordering::Relaxed) {
                    break;
                }
                match result {
                    Ok(_) => log::info!("download driver returned; restarting"),
                    Err(error) => log::warn!("download driver: {error:#}; restarting"),
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .expect("spawning download driver")
}

fn drive_incoming(client: &Client, emit: &Emitter, incoming: Incoming) {
    let (method, params) = match incoming {
        Incoming::Notification { method, params } => (method, params),
        Incoming::Request { id, method, params } => {
            refuse_request(client, &id, &method, params);
            return;
        }
    };
    match AnyNotification::decode(&method, params) {
        Ok(AnyNotification::DownloadsDriveProgress(n)) => {
            if let (Some(download), Some(progress)) = (n.download, n.progress) {
                emit.send(Event::DownloadProgress {
                    download_id: download.id,
                    progress,
                });
            }
        }
        Ok(AnyNotification::DownloadsDriveStarted(_))
        | Ok(AnyNotification::DownloadsDriveDiscarded(_)) => {
            refresh_downloads(client, emit);
        }
        Ok(AnyNotification::DownloadsDriveErrored(n)) => {
            if let Some(download) = n.download {
                emit.send(Event::DownloadErrored(download));
            }
            refresh_downloads(client, emit);
        }
        Ok(AnyNotification::DownloadsDriveFinished(n)) => {
            refresh_caves(client, emit);
            if let Some(download) = n.download {
                emit.send(Event::DownloadFinished(download));
            }
            // Finished entries stay listed, as in the itch app, until the
            // user clears them.
            refresh_downloads(client, emit);
        }
        other => log_notification(&method, other),
    }
}

/// Logs a message from butler that nothing acts on, and refuses any
/// request: only a launch call answers those.
fn log_incoming(client: &Client, incoming: Incoming) {
    match incoming {
        Incoming::Notification { method, params } => {
            log_notification(&method, AnyNotification::decode(&method, params));
        }
        Incoming::Request { id, method, params } => refuse_request(client, &id, &method, params),
    }
}

/// butler's own log lines at debug; any other notification as a line.
fn log_notification(method: &str, decoded: Result<AnyNotification, serde_json::Error>) {
    match decoded {
        Ok(AnyNotification::Log(log)) => log::debug!("butler: {}", log.message),
        Ok(other) => log::debug!("{other:?}"),
        Err(error) => log::warn!("bad {method} notification: {error}"),
    }
}

/// Turns down a request from butler that this connection does not answer.
fn refuse_request(
    client: &Client,
    id: &serde_json::Value,
    method: &str,
    params: serde_json::Value,
) {
    match AnyServerRequest::decode(method, params) {
        Ok(request) => log::warn!("unhandled server request {request:?}"),
        Err(error) => log::warn!("bad {method} request: {error}"),
    }
    let _ = client.reply_error(id, -32601, "not supported by this client");
}

/// Questions in flight between an op thread and the interface. The op
/// thread blocks on its answer; the interface answers through a command.
#[derive(Clone, Default)]
struct Prompts {
    next_id: Arc<AtomicU64>,
    waiting: Arc<Mutex<HashMap<u64, mpsc::Sender<Option<usize>>>>>,
}

/// How a prompt lays out its choices, and who is asking.
struct Look {
    origin: PromptOrigin,
    /// The choice drawn as the main one.
    primary: Option<usize>,
    /// A column rather than a row.
    stacked: bool,
    /// Detail under the first choices, one each.
    details: Vec<UploadDetail>,
}

impl Prompts {
    /// Shows a question and waits for the answer: a row of choices with
    /// the first as the primary one. `None` means dismissed, or the
    /// interface went away.
    fn ask(&self, emit: &Emitter, title: &str, body: &str, choices: &[&str]) -> Option<usize> {
        let look = Look {
            origin: PromptOrigin::Backend,
            primary: Some(0),
            stacked: false,
            details: Vec::new(),
        };
        self.show(emit, title, body, choices, look)
    }

    /// Shows a pick between equals: a column, none drawn as primary.
    fn pick(&self, emit: &Emitter, title: &str, body: &str, choices: &[&str]) -> Option<usize> {
        let look = Look {
            origin: PromptOrigin::Backend,
            primary: None,
            stacked: true,
            details: Vec::new(),
        };
        self.show(emit, title, body, choices, look)
    }

    /// A pick with detail under the first choices, one each.
    fn pick_detailed(
        &self,
        emit: &Emitter,
        origin: PromptOrigin,
        title: &str,
        body: &str,
        choices: &[&str],
        details: Vec<UploadDetail>,
    ) -> Option<usize> {
        let look = Look {
            origin,
            primary: None,
            stacked: true,
            details,
        };
        self.show(emit, title, body, choices, look)
    }

    fn show(
        &self,
        emit: &Emitter,
        title: &str,
        body: &str,
        choices: &[&str],
        look: Look,
    ) -> Option<usize> {
        let Look {
            origin,
            primary,
            stacked,
            details,
        } = look;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::channel();
        self.waiting
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, tx);
        emit.send(Event::Prompt(Prompt {
            id,
            origin,
            title: title.to_string(),
            body: body.to_string(),
            choices: choices.iter().map(|c| c.to_string()).collect(),
            focus: 0,
            primary,
            stacked,
            details,
            progress: None,
        }));
        let choice = rx.recv().ok().flatten();
        self.waiting
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
        emit.send(Event::PromptClosed(id));
        choice
    }

    /// Dismisses every open question, so the threads waiting on them
    /// move on as if the user had backed out.
    fn close_all(&self) {
        let mut waiting = self.waiting.lock().unwrap_or_else(|p| p.into_inner());
        for (_, tx) in waiting.drain() {
            let _ = tx.send(None);
        }
    }

    fn answer(&self, id: u64, choice: Option<usize>) {
        let waiting = self.waiting.lock().unwrap_or_else(|p| p.into_inner());
        match waiting.get(&id) {
            Some(tx) => {
                let _ = tx.send(choice);
            }
            None => log::debug!("answer to unknown prompt {id}"),
        }
    }
}

/// A launch's connection and the flag saying its end was asked for.
type Launching = (Cancel, Arc<AtomicBool>);

/// Launch calls in flight, so a running game can be quit from the loop.
#[derive(Clone, Default)]
struct Launches {
    inner: Arc<Mutex<LaunchesInner>>,
}

#[derive(Default)]
struct LaunchesInner {
    active: HashMap<String, Launching>,
    /// Quits asked for while the launch was still being planned, before
    /// it had a connection to cancel.
    pending: HashSet<String>,
}

impl Launches {
    /// Clears what an earlier launch of the cave left behind.
    fn begin(&self, cave_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.active.remove(cave_id);
        inner.pending.remove(cave_id);
    }

    /// Registers the connection carrying `cave_id`'s launch. Returns the
    /// flag that `quit` sets to distinguish deliberate quits from crashes.
    fn track(&self, cave_id: &str, client: &Client) -> Result<Arc<AtomicBool>> {
        let quit = Arc::new(AtomicBool::new(false));
        let cancel = client
            .cancel_handle()
            .context("cloning launch connection")?;
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if inner.pending.remove(cave_id) {
            log::info!("quitting {cave_id} before it started");
            quit.store(true, Ordering::Relaxed);
            cancel.cancel();
        }
        inner
            .active
            .insert(cave_id.to_string(), (cancel, Arc::clone(&quit)));
        Ok(quit)
    }

    fn any(&self) -> bool {
        !self
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .active
            .is_empty()
    }

    fn forget(&self, cave_id: &str) {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .active
            .remove(cave_id);
    }

    fn quit(&self, cave_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        match inner.active.get(cave_id) {
            Some((cancel, quit)) => {
                log::info!("quitting {cave_id}");
                quit.store(true, Ordering::Relaxed);
                if !crate::handheld::available() || !crate::handheld::stop() {
                    cancel.cancel();
                }
            }
            None => {
                inner.pending.insert(cave_id.to_string());
            }
        }
    }
}

/// How many of the game's last lines to keep for a failed launch.
const LAUNCH_LOG_TAIL: usize = 40;

/// What Play does once butler has said what the install holds.
enum Plan {
    /// Desktop leaves target selection to Butler.
    Launch {
        target: Option<LaunchChoice>,
        name: String,
    },
    /// The user dismissed the pick between several choices.
    Cancelled,
}

/// On handhelds choose a compatible entry locally before starting a session.
fn plan_launch(
    client: &Client,
    prompts: &Prompts,
    cave_id: &str,
    emit: &Emitter,
) -> Result<Plan, LaunchFailure> {
    if !crate::handheld::available() {
        return Ok(Plan::Launch {
            target: None,
            name: String::new(),
        });
    }
    let failure = |message: String| LaunchFailure {
        message,
        log: Vec::new(),
    };
    let cave = client
        .call(FetchCaveParams {
            cave_id: cave_id.to_string(),
            profile_id: None,
        })
        .map_err(|error| launch_failure(&error))?
        .cave
        .ok_or_else(|| failure("the game is no longer installed".into()))?;
    let name = cave
        .game
        .as_ref()
        .map_or("itch.io", |g| g.title.as_str())
        .to_string();
    let settings = client
        .call(CavesGetSettingsParams {
            cave_id: cave_id.into(),
        })
        .map_err(|error| launch_failure(&error))?
        .settings;
    if settings.sandbox == Some(true) {
        return Err(failure(
            "This game requires a sandbox, which this device cannot provide".into(),
        ));
    }
    let inspect = || {
        client
            .call(LaunchInspectParams {
                cave_id: cave_id.into(),
                deep_probe: Some(true),
            })
            .map_err(|error| launch_failure(&error))
    };
    let mut scan = inspect()?;
    let mut changed = false;

    for image in crate::handheld::appimages(&scan) {
        emit.status(format!(
            "Checking {}",
            image.file_name().unwrap_or_default().to_string_lossy()
        ));
        changed |=
            crate::handheld::unpack(&image).map_err(|error| failure(format!("{error:#}")))?;
    }
    if changed {
        scan = inspect()?;
    }
    let (mut choices, reasons) = crate::handheld::launch_choices(&scan);
    if choices.is_empty() {
        return Err(failure(reasons.join("\n")));
    }

    let index = if choices.len() == 1 {
        0
    } else {
        let names: Vec<&str> = choices.iter().map(|c| c.label.as_str()).collect();
        match prompts.pick(emit, "What do you want to launch?", "", &names) {
            Some(index) => index,
            None => return Ok(Plan::Cancelled),
        }
    };
    Ok(Plan::Launch {
        target: Some(choices.swap_remove(index)),
        name,
    })
}

/// Run one launch conversation and retain diagnostics for the game page.
#[allow(clippy::too_many_arguments)]
fn launch(
    client: &Client,
    config: &Config,
    prompts: &Prompts,
    profile_id: i64,
    cave_id: &str,
    target: Option<&LaunchChoice>,
    name: &str,
    emit: &Emitter,
    quit: &AtomicBool,
) -> (Result<(), LaunchFailure>, Run) {
    let mut errors: std::collections::VecDeque<String> = Default::default();
    let mut run = Run::default();
    let launching = LaunchCall {
        client,
        config,
        prompts,
        profile_id,
        cave_id,
        target,
        name,
        emit,
        quit,
    };
    let result = launching.run(&mut run, |line| {
        if errors.len() == LAUNCH_LOG_TAIL {
            errors.pop_front();
        }
        errors.push_back(line);
    });
    if target.is_none() && run.strategy == Some(Strategy::Native) {
        // Butler sends a supervised native game's stderr as error logs.
        let lines: Vec<_> = errors.iter().map(String::as_str).collect();
        run.stderr_tail = crate::report::tail(&lines.join("\n"), crate::report::STDERR_TAIL).into();
    } else if result.is_err() {
        errors.extend(run.stderr_tail.lines().map(str::to_owned));
    }
    let result = result.map_err(|error| LaunchFailure {
        log: errors
            .into_iter()
            .filter(|l| !l.starts_with("Relaying launch failure") && !l.starts_with("Had error"))
            .collect(),
        message: if target.is_some() {
            format!("{error:#}")
        } else {
            error.root_cause().to_string()
        },
    });
    (result, run)
}

fn launch_failure(error: &anyhow::Error) -> LaunchFailure {
    LaunchFailure {
        message: error.root_cause().to_string(),
        log: Vec::new(),
    }
}

/// Keep even an immediate exit until Butler asks for ExternalLaunch.Wait.
struct GameWorker {
    thread: std::thread::JoinHandle<(Run, Result<()>, Instant)>,
    started: Instant,
    _display: crate::handheld::Handover,
}

impl GameWorker {
    fn start(
        choice: &LaunchChoice,
        params: crate::butlerd::types::ExternalLaunchParams,
        name: &str,
        emit: &Emitter,
        quit: &AtomicBool,
        run: &mut Run,
    ) -> Result<Self> {
        choice.validate(&params)?;
        if quit.load(Ordering::Relaxed) {
            bail!("launch cancelled");
        }
        let name = name.to_string();
        let content = choice.content.clone();
        emit.send(Event::LaunchRunning);
        let display = crate::handheld::hand_over();
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("game".into())
            .spawn(move || {
                let mut run = Run::default();
                let result = crate::handheld::launch(&name, &content, &params, &tx, &mut run);
                (run, result, Instant::now())
            })?;
        match rx.recv() {
            Ok(started) => Ok(Self {
                thread,
                started,
                _display: display,
            }),
            Err(_) => {
                // A failed spawn has no Wait callback to collect its diagnostics.
                let (attempt, result, _) =
                    thread.join().map_err(|_| anyhow!("game worker panicked"))?;
                *run = attempt;
                result?;
                bail!("game exited before reporting startup")
            }
        }
    }

    /// Keep the display until the child exits, even if Butler went away.
    fn wait(self, run: &mut Run) -> Result<()> {
        let (mut seen, result, ended) = self
            .thread
            .join()
            .map_err(|_| anyhow!("game worker panicked"))?;
        seen.seconds = Some(ended.duration_since(self.started).as_secs());
        *run = seen;
        result
    }
}

/// One launch's particulars, shared by the call and its request handlers.
#[derive(Clone, Copy)]
struct LaunchCall<'a> {
    client: &'a Client,
    config: &'a Config,
    prompts: &'a Prompts,
    profile_id: i64,
    cave_id: &'a str,
    target: Option<&'a LaunchChoice>,
    name: &'a str,
    emit: &'a Emitter,
    /// Set when the user asks to quit the game.
    quit: &'a AtomicBool,
}

impl LaunchCall<'_> {
    /// Makes the `Launch` call and stays in it until the game exits,
    /// handing each error line butler logs to `on_error_line`.
    fn run(&self, run: &mut Run, mut on_error_line: impl FnMut(String)) -> Result<()> {
        let LaunchCall {
            client,
            config,
            profile_id,
            cave_id,
            target,
            emit,
            ..
        } = *self;
        let mut desktop_start = None;
        let mut worker = None;
        let mut local_result = None;
        let mut incoming = |incoming| match incoming {
            Incoming::Notification { method, params } => {
                match AnyNotification::decode(&method, params) {
                    Ok(AnyNotification::LaunchRunning(n)) => {
                        if n.pid.is_some() {
                            run.strategy = Some(Strategy::Native);
                        }
                        desktop_start = Some(Instant::now());
                        emit.send(Event::LaunchRunning);
                    }
                    Ok(AnyNotification::LaunchExited(_)) => log::info!("game exited"),
                    Ok(AnyNotification::PrereqsStarted(n)) => {
                        emit.status(format!("Installing {} prerequisites", n.tasks.len()))
                    }
                    Ok(AnyNotification::PrereqsTaskState(n)) => emit.status(format!(
                        "{}: {:?} {:.0}%",
                        n.name,
                        n.status,
                        n.progress * 100.0
                    )),
                    Ok(AnyNotification::Log(log)) => {
                        log::debug!("butler: {}", log.message);
                        match log.level {
                            LogLevel::Error => on_error_line(log.message),
                            // butler's run lock: another launch of this
                            // install has to finish first.
                            LogLevel::Info if log.message.starts_with("Waiting for") => {
                                emit.status(log.message)
                            }
                            _ => {}
                        }
                    }
                    other => log_notification(&method, other),
                }
            }
            Incoming::Request { id, method, params } => {
                let request = match AnyServerRequest::decode(&method, params) {
                    Ok(request) => request,
                    Err(error) => {
                        log::warn!("bad {method} request: {error}");
                        let _ = client.reply_error(&id, -32602, &error.to_string());
                        return;
                    }
                };
                let answer = match request {
                    AnyServerRequest::ExternalLaunch(params) => {
                        if worker.is_some() || local_result.is_some() {
                            let _ = client.reply_error(&id, -32600, "game already requested");
                            return;
                        }
                        if client.is_closed() {
                            return;
                        }
                        let spawn =
                            target
                                .context("unexpected external launch")
                                .and_then(|choice| {
                                    GameWorker::start(
                                        choice, params, self.name, emit, self.quit, run,
                                    )
                                });
                        let ok = spawn.is_ok();
                        match spawn {
                            Ok(game) => worker = Some(game),
                            Err(error) => local_result = Some(Err(error)),
                        }
                        client.reply(&id, ExternalLaunchResult { started: Some(ok) })
                    }
                    AnyServerRequest::ExternalLaunchWait(_) => match worker.take() {
                        Some(game) => {
                            let outcome = game.wait(run);
                            let crashed = outcome.is_err()
                                && !self.quit.load(Ordering::Relaxed)
                                && (run.signal.is_some()
                                    || run.exit_code.is_some_and(|code| code != 0));
                            local_result = Some(outcome);
                            client.reply(
                                &id,
                                ExternalLaunchWaitResult {
                                    crashed: Some(crashed),
                                },
                            )
                        }
                        None => client.reply_error(&id, -32600, "no game started"),
                    },
                    other => self.answer(&id, other),
                };
                if let Err(error) = answer {
                    if self.quit.load(Ordering::Relaxed) {
                        log::debug!("answering {method} after the quit: {error:#}");
                    } else {
                        log::warn!("answering {method}: {error:#}");
                    }
                    if target.is_some() {
                        // A failed write can leave both peers waiting on this launch.
                        if let Ok(cancel) = client.cancel_handle() {
                            cancel.cancel();
                        }
                    } else {
                        let _ = client.reply_error(&id, -32603, &format!("{error:#}"));
                    }
                }
            }
        };
        if let Some(choice) = target {
            let rpc = client.call_streaming(
                LaunchExternalParams {
                    cave_id: cave_id.into(),
                    profile_id: Some(profile_id),
                    target: Some(choice.target.clone()),
                },
                &mut incoming,
            );
            // A lost start reply or disconnect before Wait leaves the child
            // with us. Once started, its exit determines the launch outcome.
            if let Some(game) = worker {
                local_result = Some(game.wait(run));
            }
            if let Some(result) = local_result {
                if let Err(error) = rpc {
                    log::warn!("could not finish Butler launch session: {error:#}");
                }
                return result;
            }
            rpc?;
        } else {
            std::fs::create_dir_all(&config.prereqs_dir)
                .with_context(|| format!("creating {}", config.prereqs_dir.display()))?;
            let result = client.call_streaming(
                LaunchParams {
                    cave_id: cave_id.into(),
                    profile_id: Some(profile_id),
                    prereqs_dir: Some(config.prereqs_dir.to_string_lossy().into_owned()),
                    ..Default::default()
                },
                incoming,
            );
            // Quitting a supervised game closes the RPC connection.
            run.seconds = desktop_start.map(|at| at.elapsed().as_secs());
            result?;
        }
        Ok(())
    }

    /// Answers what butler asks in the middle of the launch.
    fn answer(&self, id: &serde_json::Value, request: AnyServerRequest) -> Result<()> {
        let LaunchCall {
            client,
            prompts,
            emit,
            ..
        } = *self;
        match request {
            AnyServerRequest::PickManifestAction(p) => {
                let names: Vec<&str> = p.actions.iter().map(|a| a.name.as_str()).collect();
                let picked = if names.len() == 1 {
                    Some(0)
                } else {
                    prompts.pick(emit, "What do you want to launch?", "", &names)
                };
                match picked {
                    Some(index) => client.reply(
                        id,
                        PickManifestActionResult {
                            index: index as i64,
                        },
                    ),
                    None => client.reply_error(id, 499, "launch cancelled"),
                }
            }
            AnyServerRequest::AcceptLicense(p) => {
                let accept =
                    prompts.ask(emit, "License agreement", &p.text, &["Accept", "Decline"])
                        == Some(0);
                client.reply(id, AcceptLicenseResult { accept })
            }
            AnyServerRequest::ShellLaunch(p) => {
                log::info!("opening {}", p.item_path);
                open::that_detached(&p.item_path)?;
                client.reply(id, ShellLaunchResult {})
            }
            AnyServerRequest::URLLaunch(p) => {
                log::info!("opening {}", p.url);
                open::that_detached(&p.url)?;
                client.reply(id, URLLaunchResult {})
            }
            AnyServerRequest::HTMLLaunch(_) => {
                // TODO: serve the folder and open a window for it.
                emit.send(Event::Error("HTML games are not supported yet".into()));
                client.reply_error(id, 501, "HTML games are not supported yet")
            }
            AnyServerRequest::AllowSandboxSetup(_) => {
                client.reply(id, AllowSandboxSetupResult { allow: false })
            }
            AnyServerRequest::PrereqsFailed(p) => {
                let go_on = prompts.ask(
                    emit,
                    "Prerequisites failed to install",
                    &p.error,
                    &["Launch anyway", "Cancel"],
                ) == Some(0);
                client.reply(id, PrereqsFailedResult { r#continue: go_on })
            }
            other => {
                log::warn!("unhandled server request {other:?}");
                client.reply_error(id, -32601, "not supported by this client")
            }
        }
    }
}

/// The background work: a fresh owned list, the update check, and the
/// collections. Runs at startup and again whenever the network comes
/// back, and is what decides whether we are online. The butler calls run
/// one after another: butlerd handles requests concurrently and two large
/// writes at once can fail on a stale sqlite snapshot, which is what
/// happened when the owned list and the collections refetched side by
/// side. The only thing alongside is [`poll_owned`], which reads. For the
/// same reason one run is under way at a time: a run asked for during
/// another follows it.
#[derive(Clone)]
struct Sync {
    profile_id: i64,
    link: Link,
    online: Arc<AtomicBool>,
    /// The cached owned list was empty and stale, so it was held back and
    /// the library shows as loading until the fresh one arrives.
    owned_held: Arc<AtomicBool>,
    /// The cached collections have been read once.
    collections_loaded: Arc<AtomicBool>,
    /// Same as `owned_held`, for the collections.
    collections_held: Arc<AtomicBool>,
    /// Butler flagged the cached collections stale.
    collections_stale: Arc<AtomicBool>,
    /// The user asked for a refresh, so every collection is refetched.
    collections_forced: Arc<AtomicBool>,
    /// Collections on screen, refetched ahead of the rest.
    collections_wanted: Arc<Mutex<Vec<i64>>>,
    /// The last run failed for a reason other than being offline, so the
    /// main loop should run it again at the next probe.
    retry: Arc<AtomicBool>,
    /// A run is under way.
    running: Arc<AtomicBool>,
    /// Asked for during a run, so the main loop starts another after it.
    again: Arc<AtomicBool>,
}

/// Marks the run over when its thread lets go of it, however it ends.
struct Running(Arc<AtomicBool>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl Sync {
    fn spawn(&self, link: &Link, emit: &Emitter) {
        if self.running.swap(true, Ordering::Relaxed) {
            log::info!("sync under way, another follows it");
            self.again.store(true, Ordering::Relaxed);
            return;
        }
        let running = Running(Arc::clone(&self.running));
        let sync = self.clone();
        self.retry.store(false, Ordering::Relaxed);
        emit.send(Event::Syncing(true));
        spawn_op(
            "sync".into(),
            Arc::clone(link),
            emit.clone(),
            |error| Event::SyncFailed(format!("{error:#}")),
            move |client, emit| {
                let _running = running;
                let result = sync.run(client, emit);
                if result.is_err() {
                    sync.release_held(emit);
                }
                // The run that follows keeps the library showing as busy.
                if !sync.again.load(Ordering::Relaxed) {
                    emit.send(Event::Syncing(false));
                }
                match result {
                    Ok(()) => Ok(()),
                    Err(error) if is_offline(&error) => {
                        sync.set_online(emit, false);
                        Ok(())
                    }
                    Err(error) => {
                        sync.retry.store(true, Ordering::Relaxed);
                        Err(error)
                    }
                }
            },
        );
    }

    fn run(&self, client: &Client, emit: &Emitter) -> Result<()> {
        if !self.collections_loaded.load(Ordering::Relaxed) {
            // Local reads only; the rows show before the network is probed.
            match cached_collections(client, self.profile_id) {
                Ok((cached, stale)) => {
                    if cached.is_empty() && stale {
                        self.collections_held.store(true, Ordering::Relaxed);
                    } else {
                        emit.send(Event::Collections(cached));
                    }
                    self.collections_loaded.store(true, Ordering::Relaxed);
                    self.collections_stale.store(stale, Ordering::Relaxed);
                }
                Err(error) => emit.send(Event::CollectionsFailed(format!("{error:#}"))),
            }
        }
        // Reaches the API, so it doubles as the network probe.
        let games = self.fetch_owned(client, emit)?;
        self.set_online(emit, true);
        emit.send(Event::OwnedGames(games));
        self.owned_held.store(false, Ordering::Relaxed);
        // Before the collections, which take a while for a big account.
        check_updates(client, emit)?;
        let forced = self.collections_forced.swap(false, Ordering::Relaxed);
        if forced || self.collections_stale.load(Ordering::Relaxed) {
            refresh_collections(
                client,
                self.profile_id,
                emit,
                forced,
                &self.collections_wanted,
                || self.collections_held.store(false, Ordering::Relaxed),
            )?;
            self.collections_stale.store(false, Ordering::Relaxed);
        }
        Ok(())
    }

    /// The fresh owned list. While the library shows as loading, the
    /// pages butler has saved so far are shown as they land.
    fn fetch_owned(&self, client: &Client, emit: &Emitter) -> Result<Vec<Arc<Game>>> {
        if !self.owned_held.load(Ordering::Relaxed) {
            return Ok(owned_games(client, self.profile_id, true)?.0);
        }
        let done = AtomicBool::new(false);
        let result = std::thread::scope(|scope| {
            scope.spawn(|| poll_owned(&self.link, emit.clone(), self.profile_id, &done));
            let result = owned_games(client, self.profile_id, true);
            done.store(true, Ordering::Relaxed);
            result
        });
        Ok(result?.0)
    }

    /// Shows what was held back, empty, so a failed sync ends on an empty
    /// library rather than a spinner.
    fn release_held(&self, emit: &Emitter) {
        if self.owned_held.swap(false, Ordering::Relaxed) {
            emit.send(Event::OwnedGames(Vec::new()));
        }
        if self.collections_held.swap(false, Ordering::Relaxed) {
            emit.send(Event::Collections(Vec::new()));
        }
    }

    fn set_online(&self, emit: &Emitter, online: bool) {
        if self.online.swap(online, Ordering::Relaxed) != online {
            log::info!("{}", if online { "online" } else { "offline" });
        }
        emit.send(Event::Online(online));
    }
}

/// Asks itch.io what is newer than the installs and hands the list to
/// the interface. Nothing is queued here: every update waits for the
/// user, direct or not. Indirect updates are butler's guesses that some
/// other upload replaced the installed one, so those are narrowed to
/// uploads that run here and dropped when none does.
fn check_updates(client: &Client, emit: &Emitter) -> Result<Vec<GameUpdate>> {
    let result = client.call(CheckUpdateParams::default())?;
    for warning in &result.warnings {
        log::warn!("update check: {warning}");
    }
    let mut updates = result.updates;
    for update in updates.iter_mut().filter(|u| !u.direct) {
        let decide = scans_decide(update.choices.iter().filter_map(|c| c.upload.as_ref()));
        update.choices.retain(|c| {
            c.upload
                .as_ref()
                .is_some_and(|u| upload_runs_here(u, decide))
        });
    }
    updates.retain(|u| !u.choices.is_empty());
    log::info!("{} updates available", updates.len());
    emit.send(Event::Updates(updates.clone()));
    Ok(updates)
}

/// Runs a butlerd call on its own connection and thread, so the main loop
/// keeps turning while it works.
fn spawn_op<F, E>(name: String, link: Link, emit: Emitter, fail: E, op: F)
where
    F: FnOnce(&Client, &Emitter) -> Result<()> + Send + 'static,
    E: Fn(anyhow::Error) -> Event + Send + std::marker::Sync + 'static,
{
    let fail = Arc::new(fail);
    let outer_emit = emit.clone();
    let outer_fail = Arc::clone(&fail);
    let outer_name = name.clone();
    let result = std::thread::Builder::new()
        .name(name.clone())
        .spawn(move || {
            let client = match connect(&link) {
                Ok(client) => client,
                Err(error) => {
                    emit.send(fail(error));
                    return;
                }
            };
            if let Err(error) = op(&client, &emit) {
                // A daemon that died mid-call is restarted by the main loop
                // and reported there; the call's own failure is noise.
                if !current(&link).alive() {
                    log::warn!("{name}: {error:#} (butler exited)");
                } else {
                    log::error!("{name}: {error:#}");
                    emit.send(fail(error));
                }
            }
        });
    if let Err(error) = result {
        outer_emit.send(outer_fail(anyhow::anyhow!(
            "spawning {outer_name}: {error}"
        )));
    }
}

/// One worker queues installs in the order asked, so butler's queue
/// matches the taps. It has its own thread because the upload picker
/// blocks on an answer from the main loop. A game on the picker holds up
/// the rest.
struct Installer {
    queue: mpsc::Sender<Box<Game>>,
    state: Arc<Mutex<InstallQueue>>,
}

#[derive(Default)]
struct InstallQueue {
    /// Games sent down the channel and not yet finished with.
    held: HashSet<i64>,
    /// Games to drop at the worker's next check.
    skipped: HashSet<i64>,
}

impl Installer {
    /// Queues the game, or if the worker already holds it, only takes back
    /// a cancel.
    fn push(&self, game: Box<Game>) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.skipped.remove(&game.id);
        if state.held.insert(game.id) {
            let _ = self.queue.send(game);
        }
    }

    fn skip(&self, game_id: i64) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .skipped
            .insert(game_id);
    }
}

fn take_skip(state: &Mutex<InstallQueue>, game_id: i64) -> bool {
    state
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .skipped
        .remove(&game_id)
}

fn spawn_installer(link: Link, emit: Emitter, config: Arc<Config>, prompts: Prompts) -> Installer {
    let (tx, rx) = mpsc::channel::<Box<Game>>();
    let state: Arc<Mutex<InstallQueue>> = Arc::default();
    let worker_state = Arc::clone(&state);
    let result = std::thread::Builder::new()
        .name("zitch-installer".into())
        .spawn(move || {
            for game in rx {
                let game_id = game.id;
                install_one(&link, &emit, &config, &prompts, &worker_state, game);
                let mut state = worker_state.lock().unwrap_or_else(|p| p.into_inner());
                state.held.remove(&game_id);
                state.skipped.remove(&game_id);
            }
        });
    if let Err(error) = result {
        log::error!("spawning the installer: {error}");
    }
    Installer { queue: tx, state }
}

fn install_one(
    link: &Link,
    emit: &Emitter,
    config: &Config,
    prompts: &Prompts,
    state: &Mutex<InstallQueue>,
    game: Box<Game>,
) {
    let game_id = game.id;
    if take_skip(state, game_id) {
        log::info!("skipped install of {}", game.title);
        return;
    }
    let fail = |error: anyhow::Error| Event::InstallFailed {
        game_id,
        error: format!("{error:#}"),
    };
    // A fresh connection each time, so a restarted daemon is found.
    let client = match connect(link) {
        Ok(client) => client,
        Err(error) => {
            emit.send(fail(error));
            return;
        }
    };
    let skipped = || take_skip(state, game_id);
    match queue_install(&client, config, prompts, emit, *game, &skipped) {
        Ok(Queued::Yes) => {}
        Ok(Queued::Declined) => emit.send(Event::InstallDeclined { game_id }),
        Ok(Queued::Skipped) => log::info!("skipped install of game {game_id}"),
        Err(error) if !current(link).alive() => {
            // The main loop restarts and reports the daemon.
            log::warn!("install-{game_id}: {error:#} (butler exited)");
        }
        Err(error) => {
            log::error!("install-{game_id}: {error:#}");
            emit.send(fail(error));
        }
    }
    refresh_downloads(&client, emit);
}

fn discard(client: &Client, emit: &Emitter, download_id: String) {
    if let Err(error) = client.call(DownloadsDiscardParams {
        download_id: download_id.clone(),
    }) {
        log::warn!("discard: {error:#}");
        emit.send(Event::DiscardFailed {
            download_id,
            error: format!("{error:#}"),
        });
    }
    refresh_downloads(client, emit);
}

fn refresh_caves(client: &Client, emit: &Emitter) {
    match all_caves(client) {
        Ok(caves) => {
            log::info!("{} installed games", caves.len());
            emit.send(Event::Caves(caves));
        }
        Err(error) => log::warn!("refreshing caves: {error:#}"),
    }
}

fn refresh_downloads(client: &Client, emit: &Emitter) {
    match client.call(DownloadsListParams {}) {
        Ok(list) => emit.send(Event::Downloads(list.downloads)),
        Err(error) => log::warn!("listing downloads: {error:#}"),
    }
}

enum Queued {
    Yes,
    /// The user backed out of the upload picker.
    Declined,
    /// The user cancelled while the uploads were being fetched or picked.
    Skipped,
}

/// Puts a game on the download queue once the user picks an upload; the
/// driver takes it from there. `skipped` is checked again just before
/// queueing, since the user may cancel during the fetch or the picker.
fn queue_install(
    client: &Client,
    config: &Config,
    prompts: &Prompts,
    emit: &Emitter,
    game: Game,
    skipped: &dyn Fn() -> bool,
) -> Result<Queued> {
    let location = install_location(client, config)?;
    // butler's compatibility filter goes by platform tags, which a ROM
    // does not carry; on a handheld every upload is fetched and judged here.
    let handheld = crate::handheld::available();
    let uploads = client
        .call(FetchGameUploadsParams {
            game_id: game.id,
            compatible: !handheld,
            fresh: Some(true),
        })?
        .uploads;
    // The scan and the filename rules can both be wrong, so on a handheld the
    // uploads they turn down stay one choice away rather than dropped.
    let (mut uploads, likely) = if handheld {
        let decide = scans_decide(&uploads);
        let (mut likely, rest): (Vec<_>, Vec<_>) = uploads
            .into_iter()
            .partition(|u| upload_runs_here(u, decide));
        let count = likely.len();
        likely.extend(rest);
        (likely, count)
    } else {
        let count = uploads.len();
        (uploads, count)
    };
    // itch.io lists only the uploads this account may download.
    if uploads.is_empty() {
        match game_price(&game) {
            Some(price) => bail!(
                "{} costs {price} and is not in your library; buy it on itch.io to download it",
                game.title
            ),
            None => bail!("{} has no downloads available to this account", game.title),
        }
    }
    // Always asked, even for one upload, so the user sees what is about
    // to download and can reach the rest.
    let index = match pick_upload(prompts, emit, &game, &uploads, likely) {
        Some(index) => index,
        None if skipped() => return Ok(Queued::Skipped),
        None => return Ok(Queued::Declined),
    };
    if skipped() {
        return Ok(Queued::Skipped);
    }
    let upload = uploads.swap_remove(index);
    let queued = client.call(InstallQueueParams {
        game: Some(game.clone()),
        upload: Some(upload),
        install_location_id: Some(location),
        reason: Some(DownloadReason::Install),
        queue_download: Some(true),
        ..Default::default()
    })?;
    log::info!("queued {} as download {}", game.title, queued.id);
    Ok(Queued::Yes)
}

/// The upload picker's title; the Downloads tab recognises it by this.
const UPLOAD_PICKER: &str = "Which download?";

fn downloads_here(title: &str, count: usize) -> String {
    if count == 1 {
        format!("{title} has one download for this device.")
    } else {
        format!("{title} has {count} downloads for this device.")
    }
}

/// A sentence for the picker when a paid game offers this account only
/// its demos, empty otherwise.
fn demo_only_note(game: &Game, uploads: &[Upload]) -> String {
    match game_price(game) {
        Some(price) if uploads.iter().all(|u| u.demo) => {
            format!(" Only the demo is in your library; the full game is {price} on itch.io.")
        }
        _ => String::new(),
    }
}

/// Asks which upload to install. `None` when the user backs out.
/// `uploads` lists the `likely` ones for this device first; the rest are
/// offered behind a choice to show everything.
fn pick_upload(
    prompts: &Prompts,
    emit: &Emitter,
    game: &Game,
    uploads: &[Upload],
    likely: usize,
) -> Option<usize> {
    let labels: Vec<&str> = uploads.iter().map(UploadExt::name).collect();
    let decide = scans_decide(uploads);
    let details: Vec<UploadDetail> = uploads.iter().map(|u| upload_detail(u, decide)).collect();
    let others = uploads.len() - likely;
    let title = &game.title;
    let demo_only = demo_only_note(game, uploads);
    if likely > 0 && others > 0 {
        let show_all = format!("Show all {} downloads", uploads.len());
        let mut choices: Vec<&str> = labels[..likely].to_vec();
        choices.push(&show_all);
        choices.push("Cancel");
        let body = format!("{}{demo_only}", downloads_here(title, likely));
        let shown = details[..likely].to_vec();
        let origin = PromptOrigin::UploadPicker {
            game_id: game.id,
            picks: likely,
        };
        let picked = prompts.pick_detailed(emit, origin, UPLOAD_PICKER, &body, &choices, shown)?;
        if picked != likely {
            return (picked < likely).then_some(picked);
        }
    }
    let mut choices = labels.clone();
    choices.push("Cancel");
    let body = if likely == 0 {
        format!("{title} has no download recognised for this device. Install one anyway?")
    } else if others == 0 {
        downloads_here(title, likely)
    } else if others == 1 {
        format!("{title}: the last download was not recognised for this device.")
    } else {
        format!("{title}: the last {others} downloads were not recognised for this device.")
    };
    let body = format!("{body}{demo_only}");
    let origin = PromptOrigin::UploadPicker {
        game_id: game.id,
        picks: labels.len(),
    };
    let picked = prompts.pick_detailed(emit, origin, UPLOAD_PICKER, &body, &choices, details)?;
    (picked < labels.len()).then_some(picked)
}

/// Asks which of an indirect update's uploads to install, showing what is
/// installed now beside what is offered. `None` when the user backs out.
fn pick_update(
    client: &Client,
    prompts: &Prompts,
    emit: &Emitter,
    update: &GameUpdate,
) -> Option<usize> {
    let title = update.game.as_ref().map_or("game", |g| g.title.as_str());
    let installed = client
        .call(FetchCaveParams {
            cave_id: update.cave_id.clone(),
            profile_id: None,
        })
        .ok()
        .and_then(|r| r.cave)
        .and_then(|cave| cave.upload)
        .map(|upload| describe_upload(&upload));
    let names: Vec<String> = update
        .choices
        .iter()
        .map(|c| {
            c.upload
                .as_ref()
                .map_or("upload".to_string(), describe_upload)
        })
        .collect();
    // One offer needs no naming on its button; the body already names it.
    let mut choices: Vec<&str> = if names.len() == 1 {
        vec!["Install"]
    } else {
        names.iter().map(String::as_str).collect()
    };
    choices.push("Cancel");
    let mut body = format!(
        "A newer upload of {title} appeared after it was installed. It may be a new \
         version or something else, like extra content. Installing it replaces the \
         current install.\n"
    );
    if let Some(installed) = installed {
        body.push_str(&format!("\nInstalled: {installed}"));
    }
    body.push_str(&format!("\nOffered: {}", names.join(", ")));
    // One offer is a yes-or-no question; several are a pick between them.
    let picked = if names.len() == 1 {
        prompts.ask(emit, "Update?", &body, &choices)?
    } else {
        prompts.pick(emit, "Update?", &body, &choices)?
    };
    (picked < names.len()).then_some(picked)
}

/// "name (Linux)" for telling uploads apart in a prompt.
fn describe_upload(upload: &Upload) -> String {
    let platforms = upload_platform_names(upload);
    if platforms.is_empty() {
        upload.name().to_string()
    } else {
        format!("{} ({})", upload.name(), platforms.join(", "))
    }
}

fn queue_update(client: &Client, update: &GameUpdate, choice: usize) -> Result<()> {
    let choice = update
        .choices
        .get(choice)
        .ok_or_else(|| anyhow!("update for cave {} has no choice {choice}", update.cave_id))?;
    let queued = client.call(InstallQueueParams {
        cave_id: Some(update.cave_id.clone()),
        game: update.game.clone(),
        upload: choice.upload.clone(),
        build: choice.build.clone(),
        reason: Some(DownloadReason::Update),
        queue_download: Some(true),
        fast_queue: Some(true),
        ..Default::default()
    })?;
    log::info!(
        "queued update for {} as download {}",
        update.game.as_ref().map_or("?", |g| g.title.as_str()),
        queued.id
    );
    Ok(())
}

/// The first install location, created from the config when there is none.
fn install_location(client: &Client, config: &Config) -> Result<String> {
    let locations = client
        .call(InstallLocationsListParams {})?
        .install_locations;
    if let Some(first) = locations.into_iter().next() {
        return Ok(first.id);
    }
    std::fs::create_dir_all(&config.install_dir)
        .with_context(|| format!("creating {}", config.install_dir.display()))?;
    let added = client.call(InstallLocationsAddParams {
        id: None,
        path: config.install_dir.to_string_lossy().into_owned(),
    })?;
    log::info!("added install location {}", config.install_dir.display());
    added
        .install_location
        .map(|location| location.id)
        .ok_or_else(|| anyhow!("Install.Locations.Add returned no location"))
}

/// Signs in with what is saved or given. `None` means there is nothing to
/// sign in with and the user has to.
fn sign_in(client: &Client, config: &Config, emit: &Emitter) -> Result<Option<Profile>> {
    let mut saved = client.call(ProfileListParams {})?.profiles;
    saved.sort_by(|a, b| b.last_connected.cmp(&a.last_connected));
    let chosen = match config.profile_id {
        Some(id) => Some(saved.iter().find(|p| p.id == id).ok_or_else(|| {
            let choices: Vec<String> = saved
                .iter()
                .map(|p| {
                    format!(
                        "{} ({})",
                        p.id,
                        p.user.as_ref().map_or("?", |u| u.username.as_str())
                    )
                })
                .collect();
            anyhow!(
                "no saved profile with id {id}; saved profiles: {}",
                if choices.is_empty() {
                    "none".to_string()
                } else {
                    choices.join(", ")
                }
            )
        })?),
        None => saved.first(),
    };
    if let Some(entry) = chosen {
        emit.status(format!(
            "Using saved login for {}",
            entry.user.as_ref().map_or("?", |u| u.username.as_str())
        ));
        let result = client.call(ProfileUseSavedLoginParams {
            profile_id: entry.id,
        })?;
        return result
            .profile
            .map(Some)
            .ok_or_else(|| anyhow!("saved login returned no profile"));
    }
    let Some(api_key) = &config.api_key else {
        log::info!("no saved profile in {}", config.dbpath.display());
        return Ok(None);
    };
    emit.status("Signing in with API key");
    let result = client
        .call(ProfileLoginWithAPIKeyParams {
            api_key: api_key.clone(),
        })
        .context("API key login")?;
    result
        .profile
        .map(Some)
        .ok_or_else(|| anyhow!("login returned no profile"))
}

/// The OAuth client registered for the device sign-in.
const LOGIN_CLIENT_ID: &str = "d59031fc193811bb3e6af0f8eeeb2c18";

/// The device sign-in, until a profile is signed in or the app shuts
/// down, which returns `None`. butler runs the request on a connection
/// of its own; this thread keeps `client` free to cancel it. A failure is
/// shown and waits for a retry.
fn await_login(
    link: &Link,
    client: &Client,
    emit: &Emitter,
    commands: &mpsc::Receiver<Command>,
) -> Option<Profile> {
    let fail = |message: String| {
        log::warn!("{message}");
        emit.send(Event::LoginFailed(message));
        wait_for_retry(commands)
    };
    // The page's checkbox; butler asks for its state at the exchange.
    let share_device_info = Arc::new(AtomicBool::new(true));
    for attempt in 1.. {
        emit.status("Requesting a sign-in code");
        let id = format!("login-{attempt}");
        let (result_tx, result_rx) = mpsc::channel();
        let started = spawn_login(
            link,
            id.clone(),
            emit.clone(),
            &share_device_info,
            result_tx,
        );
        if let Err(error) = started {
            if !fail(format!("{error:#}")) {
                return None;
            }
            continue;
        }
        emit.status("Waiting for the sign-in to be approved");

        // Asked again each tick until butler knows the call: a cancel
        // right after the start can get there before the call does.
        let mut cancelling = false;
        let result = loop {
            match commands.recv_timeout(LOGIN_TICK) {
                Ok(Command::RetryLogin) => cancelling = true,
                Ok(Command::SetShareDeviceInfo(flag)) => {
                    share_device_info.store(flag, Ordering::Relaxed);
                }
                Ok(Command::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = client.call(ProfileLoginWithDeviceCancelParams { id: id.clone() });
                    return None;
                }
                Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if cancelling {
                match client.call(ProfileLoginWithDeviceCancelParams { id: id.clone() }) {
                    Ok(result) => cancelling = !result.did_cancel,
                    Err(error) => log::warn!("cancelling sign-in: {error:#}"),
                }
            }
            match result_rx.try_recv() {
                Ok(result) => break result,
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    break Err(anyhow!("the sign-in thread went away"));
                }
            }
        };

        let message = match result {
            Ok(result) => match result.profile {
                Some(profile) => return Some(profile),
                None => "Signing in returned no profile".to_string(),
            },
            Err(error) => match rpc_code(&error) {
                Some(code) if code == Code::OPERATION_CANCELLED.0 => continue,
                Some(code) if code == Code::PROFILE_LOGIN_WITH_DEVICE_DENIED.0 => {
                    "The sign-in was cancelled on the phone".to_string()
                }
                _ if is_offline(&error) => {
                    "Signing in needs a network connection; connect and retry".to_string()
                }
                _ => format!("Signing in: {error:#}"),
            },
        };
        if !fail(message) {
            return None;
        }
    }
    None
}

/// How often the sign-in loop checks whether butler has answered.
const LOGIN_TICK: Duration = Duration::from_millis(200);

/// One `Profile.LoginWithDevice` call for [`await_login`], on its own
/// connection and thread.
fn spawn_login(
    link: &Link,
    id: String,
    emit: Emitter,
    share_device_info: &Arc<AtomicBool>,
    result: mpsc::Sender<Result<ProfileLoginWithDeviceResult>>,
) -> Result<()> {
    let login = connect(link)?;
    let share_device_info = Arc::clone(share_device_info);
    std::thread::Builder::new()
        .name("zitch-login".into())
        .spawn(move || {
            let params = ProfileLoginWithDeviceParams {
                id,
                client_id: LOGIN_CLIENT_ID.into(),
            };
            let outcome = login.call_streaming(params, |incoming| match incoming {
                Incoming::Notification { method, params } => {
                    match AnyNotification::decode(&method, params) {
                        Ok(AnyNotification::ProfileLoginWithDeviceChallenge(n)) => {
                            // On with each new code, as the page's checkbox is
                            share_device_info.store(true, Ordering::Relaxed);
                            emit.send(Event::LoginRequired {
                                url: n.url,
                                user_code: n.user_code,
                            });
                        }
                        Ok(other) => log::debug!("{other:?}"),
                        Err(error) => log::warn!("bad {method} notification: {error}"),
                    }
                }
                Incoming::Request { id, method, params } => {
                    match AnyServerRequest::decode(&method, params) {
                        Ok(AnyServerRequest::ProfileLoginWithDeviceRequestDeviceInfo(_)) => {
                            let device_info = share_device_info
                                .load(Ordering::Relaxed)
                                .then(crate::device_info::gather)
                                .unwrap_or_default();
                            let _ = login.reply(
                                &id,
                                ProfileLoginWithDeviceRequestDeviceInfoResult { device_info },
                            );
                        }
                        Ok(request) => {
                            log::warn!("sign-in asked {request:?}; not supported");
                            let _ = login.reply_error(&id, -32601, "not supported by this client");
                        }
                        Err(error) => {
                            log::warn!("bad {method} request: {error}");
                            let _ = login.reply_error(&id, -32602, &error.to_string());
                        }
                    }
                }
            });
            let _ = result.send(outcome);
        })
        .context("spawning the sign-in thread")?;
    Ok(())
}

/// Whether the user asked for another go rather than quitting.
fn wait_for_retry(commands: &mpsc::Receiver<Command>) -> bool {
    loop {
        match commands.recv() {
            Ok(Command::RetryLogin) => return true,
            Ok(Command::Shutdown) | Err(_) => return false,
            Ok(_) => {}
        }
    }
}

/// The games the profile owns and whether butler's cache of them is stale.
fn owned_games(client: &Client, profile_id: i64, fresh: bool) -> Result<(Vec<Arc<Game>>, bool)> {
    let mut stale = false;
    let games = paginate(|cursor| {
        let page = client.call(FetchProfileOwnedKeysParams {
            profile_id,
            limit: Some(100),
            // The first page's fresh fetch saves the whole list; the
            // rest read it back.
            fresh: Some(fresh && cursor.is_none()),
            cursor,
            ..Default::default()
        })?;
        stale |= page.stale == Some(true);
        let games = page
            .items
            .into_iter()
            .filter_map(|key| key.game.map(Arc::new))
            .collect();
        Ok((games, page.next_cursor))
    })?;
    Ok((games, stale && !fresh))
}

/// Walks a paged butler call: `page` fetches with the cursor the last page
/// gave (none for the first) and returns its items and the next cursor,
/// which is missing or empty at the end.
fn paginate<T>(
    mut page: impl FnMut(Option<String>) -> Result<(Vec<T>, Option<String>)>,
) -> Result<Vec<T>> {
    let mut all = Vec::new();
    let mut cursor = None;
    loop {
        let (items, next) = page(cursor.take())?;
        all.extend(items);
        match next {
            Some(next) if !next.is_empty() => cursor = Some(next),
            _ => return Ok(all),
        }
    }
}

/// Sends the owned list as butler saves it, page by page, until `done`.
/// Reads on its own connection while the fresh fetch writes.
fn poll_owned(link: &Link, emit: Emitter, profile_id: i64, done: &AtomicBool) {
    let Ok(client) = connect(link) else {
        return;
    };
    let mut shown = 0;
    loop {
        for _ in 0..5 {
            if done.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        match owned_games(&client, profile_id, false) {
            Ok((games, _)) if games.len() > shown => {
                shown = games.len();
                emit.send(Event::OwnedGames(games));
            }
            Ok(_) => {}
            Err(error) => log::warn!("reading owned games: {error:#}"),
        }
    }
}

const COLLECTION_PAGE: i64 = 100;

/// The cached collections, each with its first page of games, and
/// whether any of it is stale.
fn cached_collections(client: &Client, profile_id: i64) -> Result<(Vec<CollectionGames>, bool)> {
    let (list, mut stale) = collection_list(client, profile_id, false)?;
    let mut shelves = Vec::with_capacity(list.len());
    for collection in list {
        let (shelf, shelf_stale) = collection_shelf(client, profile_id, collection, false)?;
        stale |= shelf_stale;
        shelves.push(shelf);
    }
    Ok((shelves, stale))
}

/// Fetches the collection list, sends it with the games already cached,
/// then refetches the games one collection at a time so each row fills in
/// as it arrives: the `wanted` ones on screen first, then display order.
/// Only stale collections are refetched unless `all`. `sent` runs once the
/// list is out.
fn refresh_collections(
    client: &Client,
    profile_id: i64,
    emit: &Emitter,
    all: bool,
    wanted: &Mutex<Vec<i64>>,
    sent: impl FnOnce(),
) -> Result<()> {
    let (list, _) = collection_list(client, profile_id, true)?;
    let mut shelves = Vec::with_capacity(list.len());
    for collection in list {
        let (mut shelf, stale) = collection_shelf(client, profile_id, collection, false)?;
        shelf.refreshing = all || stale;
        shelves.push(shelf);
    }
    let mut due: Vec<Collection> = shelves
        .iter()
        .filter(|s| s.refreshing)
        .map(|s| s.collection.clone())
        .collect();
    emit.send(Event::Collections(shelves));
    sent();
    while !due.is_empty() {
        let next = wanted
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find_map(|id| due.iter().position(|c| c.id == *id))
            .unwrap_or(0);
        let collection = due.remove(next);
        let (shelf, _) = collection_shelf(client, profile_id, collection, true)?;
        emit.send(Event::CollectionRefreshed(shelf));
    }
    Ok(())
}

fn collection_list(
    client: &Client,
    profile_id: i64,
    fresh: bool,
) -> Result<(Vec<Collection>, bool)> {
    let mut stale = false;
    let collections = paginate(|cursor| {
        let page = client.call(FetchProfileCollectionsParams {
            profile_id,
            limit: Some(100),
            // The first page's fresh fetch saves the whole list; the
            // rest read it back.
            fresh: Some(fresh && cursor.is_none()),
            cursor,
            ..Default::default()
        })?;
        stale |= page.stale == Some(true);
        Ok((page.items, page.next_cursor))
    })?;
    Ok((collections, stale))
}

/// A collection's first page of games; rows fetch the rest as they are
/// scrolled. With `fresh`, butler pulls the whole collection into its
/// database on this call, so later pages are local.
fn collection_shelf(
    client: &Client,
    profile_id: i64,
    collection: Collection,
    fresh: bool,
) -> Result<(CollectionGames, bool)> {
    let page = client.call(FetchCollectionGamesParams {
        profile_id,
        collection_id: collection.id,
        limit: Some(COLLECTION_PAGE),
        fresh: Some(fresh),
        ..Default::default()
    })?;
    let shelf = CollectionGames {
        collection,
        games: page
            .items
            .into_iter()
            .filter_map(|item| item.game.map(Arc::new))
            .collect(),
        next_cursor: page.next_cursor.filter(|c| !c.is_empty()),
        refreshing: false,
    };
    Ok((shelf, page.stale == Some(true)))
}

/// Every game in the collection that passes `query`, all pages.
fn filtered_games(
    client: &Client,
    profile_id: i64,
    collection_id: i64,
    query: &CollectionGamesFilters,
) -> Result<Vec<Arc<Game>>> {
    paginate(|cursor| {
        collection_page(
            client,
            profile_id,
            collection_id,
            cursor,
            Some(query.clone()),
        )
    })
}

/// One page of a collection's games from butler's database, and the cursor
/// for the page after it.
fn collection_page(
    client: &Client,
    profile_id: i64,
    collection_id: i64,
    cursor: Option<String>,
    filters: Option<CollectionGamesFilters>,
) -> Result<(Vec<Arc<Game>>, Option<String>)> {
    let page = client.call(FetchCollectionGamesParams {
        profile_id,
        collection_id,
        limit: Some(COLLECTION_PAGE),
        cursor,
        filters,
        fresh: Some(false),
        ..Default::default()
    })?;
    Ok((
        page.items
            .into_iter()
            .filter_map(|item| item.game.map(Arc::new))
            .collect(),
        page.next_cursor.filter(|c| !c.is_empty()),
    ))
}

fn all_caves(client: &Client) -> Result<Vec<Cave>> {
    paginate(|cursor| {
        let page = client.call(FetchCavesParams {
            limit: Some(100),
            cursor,
            ..Default::default()
        })?;
        Ok((page.items, page.next_cursor))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_launch(
        client: &Client,
        choice: Option<&LaunchChoice>,
    ) -> (Result<(), LaunchFailure>, Run) {
        let config = Config {
            butler: PathBuf::new(),
            dbpath: PathBuf::new(),
            api_key: None,
            profile_id: None,
            api_url: String::new(),
            install_dir: PathBuf::new(),
            prereqs_dir: std::env::temp_dir(),
            low_power: false,
            simulate_offline: true,
        };
        let emit = Emitter {
            events: mpsc::channel().0,
            waker: Waker::default(),
        };
        launch(
            client,
            &config,
            &Prompts::default(),
            1,
            "cave",
            choice,
            "game",
            &emit,
            &AtomicBool::new(false),
        )
    }

    #[test]
    fn desktop_disconnect_preserves_native_run() {
        use std::io::{BufRead, BufReader, Write};

        // A supervised quit ends the connection without a Launch reply.
        let (client, mut server) = Client::test_pair();
        let peer = std::thread::spawn(move || {
            let mut line = String::new();
            BufReader::new(&server).read_line(&mut line).unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line).unwrap()["method"],
                "Launch"
            );
            server.write_all(concat!(
                "{\"method\":\"LaunchRunning\",\"params\":{\"pid\":42}}\n",
                "{\"method\":\"Log\",\"params\":{\"level\":\"error\",\"message\":\"from game\"}}\n",
            ).as_bytes()).unwrap();
        });
        let (result, run) = test_launch(&client, None);
        peer.join().unwrap();
        assert_eq!(result.unwrap_err().log, ["from game"]);
        assert_eq!(run.strategy, Some(Strategy::Native));
        assert!(run.seconds.is_some());
        assert_eq!(run.stderr_tail, "from game");
    }

    fn script_launch(
        folder: &std::path::Path,
    ) -> (LaunchChoice, crate::butlerd::types::ExternalLaunchParams) {
        use crate::butlerd::types::{
            Candidate, ExternalLaunchParams, ExternalLaunchTarget, Flavor, LaunchInspectResult,
        };
        let scan = LaunchInspectResult {
            install_folder: folder.to_string_lossy().into_owned(),
            candidates: vec![Candidate {
                path: "game.sh".into(),
                flavor: Flavor::Script,
                ..Default::default()
            }],
            ..Default::default()
        };
        let choice = crate::handheld::launch_choices(&scan).0.remove(0);
        let params = ExternalLaunchParams {
            working_directory: Some(scan.install_folder.clone()),
            install_folder: scan.install_folder,
            target: Some(ExternalLaunchTarget {
                relative_path: "game.sh".into(),
                full_target_path: folder.join("game.sh").to_string_lossy().into_owned(),
                candidate: scan.candidates.into_iter().next(),
                ..Default::default()
            }),
            ..Default::default()
        };
        (choice, params)
    }

    #[cfg(unix)]
    #[test]
    fn handheld_disconnect_keeps_the_game_and_its_result() {
        use serde_json::json;
        use std::io::{BufRead, BufReader, Write};

        let folder = std::env::temp_dir().join(format!("zitch-disconnect-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        let script = folder.join("game.sh");
        std::os::unix::fs::symlink("/bin/sh", &script).unwrap();
        let (choice, mut params) = script_launch(&folder);
        for (send_wait, code) in [(false, 0), (true, 0), (true, 7)] {
            params.args = vec![
                "-c".into(),
                format!("sleep 0.15; echo finished >&2; exit {code}"),
            ];
            let (client, server) = Client::test_pair();
            let start = json!({"id":10, "method":"ExternalLaunch", "params":params});
            let peer = std::thread::spawn(move || {
                server
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(server);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                writeln!(reader.get_mut(), "{start}").unwrap();
                line.clear();
                reader.read_line(&mut line).unwrap();
                assert_eq!(
                    serde_json::from_str::<serde_json::Value>(&line).unwrap()["result"]["started"],
                    true
                );
                if send_wait {
                    let wait = json!({"id":11, "method":"ExternalLaunch.Wait", "params":{}});
                    writeln!(reader.get_mut(), "{wait}").unwrap();
                }
                // Disconnect either before Wait or during it.
            });
            let (result, run) = test_launch(&client, Some(&choice));
            peer.join().unwrap();
            assert_eq!(run.exit_code, Some(code));
            assert_eq!(run.stderr_tail.trim(), "finished");
            assert!(run.seconds.is_some());
            if code == 0 {
                result.unwrap();
            } else {
                assert!(result.unwrap_err().message.contains("exit status: 7"));
            }
        }
        std::fs::remove_file(script).unwrap();
        std::fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn failed_spawn_keeps_the_attempt_without_playtime() {
        let folder = std::env::temp_dir().join(format!("zitch-missing-{}", std::process::id()));
        assert!(!folder.exists());
        let (choice, params) = script_launch(&folder);
        let mut run = Run::default();
        let emit = Emitter {
            events: mpsc::channel().0,
            waker: Waker::default(),
        };
        assert!(
            GameWorker::start(
                &choice,
                params,
                "game",
                &emit,
                &AtomicBool::new(false),
                &mut run
            )
            .is_err()
        );
        assert_eq!(run.strategy, Some(Strategy::Native));
        assert_eq!(run.launch_target.as_deref(), Some("native game.sh"));
        assert_eq!(run.seconds, None);
    }

    #[test]
    fn butler_version_labels() {
        let version = |short: &str, long: &str| VersionGetResult {
            version: short.into(),
            version_string: long.into(),
        };
        let head =
            "head, built on Sep 17 2026 @ 00:53:24, ref 2e450f1220d0ed876acc24dc21681a964e207cf3";
        assert_eq!(butler_version_label(&version("head", head)), "head 2e450f1");
        assert_eq!(
            butler_version_label(&version("head", "head, no build date")),
            "head"
        );
        assert_eq!(
            butler_version_label(&version(
                "v15.24.0",
                "v15.24.0, built on ..., ref abcdef0123"
            )),
            "v15.24.0"
        );
    }
}
