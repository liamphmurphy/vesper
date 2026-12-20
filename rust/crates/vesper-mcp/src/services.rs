//! Compile-time dependency injection container shared between `vesper-mcp` and
//! `vesper-http`.
//!
//! All domain services and shared HTTP clients are constructed once at startup
//! from [`ApplicationServicesConfig`] and stored as strongly typed `Arc<T>`
//! fields on [`ApplicationServices`], replacing both per-request service
//! construction in HTTP handlers and the runtime `AnyMap` extension bag on
//! [`crate::Deps`].

mod meetings;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::warroom_stores::{CalendarDecisionReminders, WikiDecisionNotes};
use sqlx::PgPool;
use vesper_comms::calendar::Service as CalendarService;
use vesper_comms::connectors::Service as ConnectorsService;
use vesper_comms::mail::service::Service as MailService;
use vesper_comms::media::providers::gemini;
use vesper_comms::media::{
    MusicRunner, Registry as MediaRegistry, Service as MediaService, register_local_mlx_placeholder,
};
use vesper_comms::msgbridge::Service as MsgBridgeService;
use vesper_comms::pdfrender::Native as NativePdfRenderer;
use vesper_comms::recordings::{ReminderSyncer, Service as RecordingsService};
use vesper_comms::transcript::YouTube as YouTubeTranscripts;
use vesper_core::blob;
use vesper_core::secrets::SecretBox;
use vesper_customapps::customapps::{
    HlsRelay, Media as CustomAppsMedia, MediaBlobs, Nix, Service as CustomAppsService,
};
use vesper_customapps::dbstudio::Service as DbStudioService;
use vesper_db::secrets::Service as SecretsService;
use vesper_dev::checkpoints::Service as CheckpointsService;
use vesper_dev::evals::Service as EvalsService;
use vesper_dev::githubpr::Service as GitHubPrService;
use vesper_dev::skillproposals::Service as SkillProposalsService;
use vesper_dev::warroom::Service as WarRoomService;
use vesper_knowledge::artifacts::Service as ArtifactsService;
use vesper_knowledge::canvas::Service as CanvasService;
use vesper_knowledge::designs::Service as DesignsService;
use vesper_knowledge::docs::Service as DocsService;
use vesper_knowledge::home::Service as HomeService;
use vesper_knowledge::linkpreview::Fetcher as LinkPreviewFetcher;
use vesper_knowledge::memory::Service as MemoryService;
use vesper_knowledge::photos::Service as PhotosService;
use vesper_knowledge::retention::Service as RetentionService;
use vesper_knowledge::semantic::{
    Embedder, HttpEmbedder, LocalConceptEmbedder, Service as SemanticService, SwappableEmbedder,
    default_embedder_for_data_dir,
};
use vesper_knowledge::sheets::Service as SheetsService;
use vesper_knowledge::slides::Service as SlidesService;
use vesper_knowledge::wiki::Service as WikiService;
use vesper_knowledge::wiki::folder_sync::FolderSyncService;

const DEFAULT_ARTIFACT_BUCKET: &str = "artifacts";
const DEFAULT_PUBLIC_URL: &str = "http://localhost:8000";
const SHARED_HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const SHARED_HTTP_REDIRECT_LIMIT: usize = 3;

/// Startup configuration used to construct [`ApplicationServices`].
#[derive(Clone)]
pub struct ApplicationServicesConfig {
    pub pool: PgPool,
    pub blobs: Option<Arc<blob::Store>>,
    pub secrets_key: Option<Arc<SecretBox>>,
    pub public_url: Arc<str>,
    pub data_dir: Option<PathBuf>,
    pub artifact_bucket: String,
}

impl ApplicationServicesConfig {
    /// Creates a config with sensible defaults, picking up `SECRETS_KEY` from
    /// the environment if present and valid.
    pub fn new(pool: PgPool) -> Self {
        let secrets_key = std::env::var("SECRETS_KEY")
            .ok()
            .and_then(|raw| SecretBox::new(&raw).ok().flatten())
            .map(Arc::new);
        Self {
            pool,
            blobs: None,
            secrets_key,
            public_url: Arc::from(DEFAULT_PUBLIC_URL),
            data_dir: None,
            artifact_bucket: DEFAULT_ARTIFACT_BUCKET.to_owned(),
        }
    }

    #[must_use]
    pub fn with_blobs(mut self, blobs: Option<Arc<blob::Store>>) -> Self {
        self.blobs = blobs;
        self
    }

    #[must_use]
    pub fn with_secrets_key(mut self, secrets_key: Option<Arc<SecretBox>>) -> Self {
        self.secrets_key = secrets_key;
        self
    }

    #[must_use]
    pub fn with_public_url(mut self, public_url: impl Into<Arc<str>>) -> Self {
        self.public_url = public_url.into();
        self
    }

    #[must_use]
    pub fn with_data_dir(mut self, data_dir: Option<PathBuf>) -> Self {
        self.data_dir = data_dir;
        self
    }

    #[must_use]
    pub fn with_artifact_bucket(mut self, bucket: impl Into<String>) -> Self {
        self.artifact_bucket = bucket.into();
        self
    }
}

/// Compile-time strongly typed container of all domain services and shared
/// clients, constructed once at startup and shared between `vesper-http` and
/// `vesper-mcp`.
#[derive(Clone)]
pub struct ApplicationServices {
    pub http_client: reqwest::Client,

    // Knowledge domain
    pub artifacts: Arc<ArtifactsService>,
    pub wiki: Arc<WikiService>,
    pub canvas: Arc<CanvasService>,
    pub docs: Arc<DocsService>,
    pub designs: Arc<DesignsService>,
    pub slides: Arc<SlidesService>,
    pub sheets: Arc<SheetsService>,
    pub memory: Arc<MemoryService>,
    pub semantic: Arc<SemanticService>,
    pub home: Arc<HomeService>,
    pub link_preview_fetcher: Arc<LinkPreviewFetcher>,
    pub photos: Arc<PhotosService>,
    pub retention: Arc<RetentionService>,
    pub folder_sync: Arc<FolderSyncService>,

    // Secrets & Comms domain
    pub secrets_key: Option<Arc<SecretBox>>,
    pub secrets: Arc<SecretsService>,
    pub mail: Arc<MailService>,
    pub calendar: Arc<CalendarService>,
    pub recordings: Arc<RecordingsService>,
    pub msg_bridge: Arc<MsgBridgeService>,
    pub media: Arc<MediaService>,
    pub connectors: Option<Arc<ConnectorsService>>,
    pub music: Arc<MusicRunner>,
    pub pdf_renderer: Arc<NativePdfRenderer>,
    pub youtube: Arc<YouTubeTranscripts>,

    // Custom Apps & DB Studio domain
    pub custom_apps: Arc<CustomAppsService>,
    pub hls_relay: HlsRelay,
    pub db_studio: Arc<DbStudioService>,

    // Dev domain
    pub github_pr: Arc<GitHubPrService>,
    pub war_room: Arc<WarRoomService>,
    pub evals: Arc<EvalsService>,
    pub skill_proposals: Arc<SkillProposalsService>,
    pub checkpoints: Arc<CheckpointsService>,
}

fn default_media_registry() -> Arc<MediaRegistry> {
    let reg = MediaRegistry::new();
    gemini::register(&reg, gemini::Options::default());
    register_local_mlx_placeholder(&reg);
    Arc::new(reg)
}

fn build_shared_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(
            SHARED_HTTP_REDIRECT_LIMIT,
        ))
        .timeout(SHARED_HTTP_TIMEOUT)
        .user_agent("Vesper/1.0")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

impl ApplicationServices {
    /// Fallible constructor that builds all domain services from `cfg` using a
    /// pre-resolved semantic embedder.
    fn try_build_with_embedder(
        cfg: &ApplicationServicesConfig,
        embedder: Arc<dyn Embedder>,
    ) -> Result<Self, reqwest::Error> {
        let pool = &cfg.pool;
        let http_client = build_shared_http_client();

        // Knowledge services
        let artifacts_val = ArtifactsService {
            pool: pool.clone(),
            blobs: cfg.blobs.clone(),
            bucket: cfg.artifact_bucket.clone(),
        };
        let wiki_val = WikiService::new(pool.clone(), artifacts_val.clone());
        let artifacts = Arc::new(artifacts_val);
        let wiki = Arc::new(wiki_val.clone());
        let canvas = Arc::new(CanvasService::new(pool.clone()));
        let docs = Arc::new(DocsService::new(pool.clone(), None));
        let designs = Arc::new(DesignsService::new(pool.clone(), None));
        let slides = Arc::new(SlidesService::new(pool.clone(), None));

        let mut sheets_val = SheetsService::new(pool.clone());
        sheets_val.wiki = Some(wiki_val.clone());
        let sheets = Arc::new(sheets_val);

        let memory = Arc::new(MemoryService::new(pool.clone()));
        let semantic = Arc::new(SemanticService::new(pool.clone(), Some(embedder)));
        let home = Arc::new(HomeService::new(pool.clone()));

        let link_preview_fetcher = Arc::new(LinkPreviewFetcher::new()?);
        let photos = Arc::new(PhotosService::new(
            pool.clone(),
            cfg.blobs.clone(),
            cfg.artifact_bucket.clone(),
            Arc::clone(&link_preview_fetcher),
        ));
        let retention = Arc::new(RetentionService::new(
            pool.clone(),
            Arc::clone(&link_preview_fetcher),
            None,
        ));
        let folder_sync = Arc::new(FolderSyncService::new(wiki_val));

        // Secrets & Comms services
        let secrets_val = SecretsService::new(pool.clone(), cfg.secrets_key.clone());
        let secrets = Arc::new(secrets_val.clone());
        let mail = Arc::new(MailService::new(pool.clone(), cfg.secrets_key.clone()));

        let calendar_val = CalendarService::new(pool.clone(), secrets_val.clone());
        let calendar = Arc::new(calendar_val);

        let mut recordings_val = RecordingsService::new(pool.clone());
        recordings_val.blobs = cfg.blobs.clone();
        recordings_val.bucket = cfg.artifact_bucket.clone();
        recordings_val.wiki = Some(Arc::new(meetings::Notes(wiki.clone())));
        recordings_val.semantic = Some(Arc::new(meetings::Recall(semantic.clone())));
        recordings_val.calendar = Some(Arc::clone(&calendar) as Arc<dyn ReminderSyncer>);
        let recordings = Arc::new(recordings_val);

        let msg_bridge = Arc::new(MsgBridgeService::new(Some(pool.clone()), Vec::new()));

        let media_val = MediaService::new(
            pool.clone(),
            Some(secrets_val),
            Some(default_media_registry()),
        );
        let music = Arc::new(MusicRunner::new(
            media_val.clone(),
            pool.clone(),
            cfg.blobs.clone(),
            cfg.artifact_bucket.clone(),
        ));
        let media = Arc::new(media_val);

        let connectors = ConnectorsService::new(
            pool.clone(),
            cfg.secrets_key.clone(),
            cfg.public_url.as_ref(),
        )
        .ok()
        .map(Arc::new);

        let pdf_renderer = Arc::new(NativePdfRenderer::new());
        let youtube = Arc::new(YouTubeTranscripts::new());

        // Custom Apps & DB Studio
        let mut custom_apps_val = CustomAppsService::new(pool.clone());
        if let Some(ref blobs) = cfg.blobs {
            custom_apps_val.media = Some(CustomAppsMedia::new(
                pool.clone(),
                Arc::clone(blobs) as Arc<dyn MediaBlobs>,
                cfg.artifact_bucket.clone(),
            ));
        }
        let hls_relay = HlsRelay::new();
        custom_apps_val.hls_relay = Some(hls_relay.clone());
        custom_apps_val.nix = Some(Nix::new(pool.clone()));
        let custom_apps = Arc::new(custom_apps_val);

        let db_studio = Arc::new(DbStudioService::new(pool.clone(), cfg.secrets_key.clone()));

        // Dev domain services
        let github_pr = Arc::new(GitHubPrService::default());
        let mut war_room_val = WarRoomService::new(pool.clone());
        war_room_val.decision_notes = Some(Arc::new(WikiDecisionNotes(WikiService::clone(&wiki))));
        war_room_val.decision_reminders = Some(Arc::new(CalendarDecisionReminders(
            CalendarService::clone(&calendar),
        )));
        let war_room = Arc::new(war_room_val);
        let evals = Arc::new(EvalsService::new(pool.clone()));
        let skill_proposals = Arc::new(SkillProposalsService::new(Some(pool.clone())));
        let snapshot_dir = cfg.data_dir.clone().unwrap_or_default();
        let checkpoints = Arc::new(CheckpointsService::new(Some(pool.clone()), snapshot_dir));

        Ok(Self {
            http_client,
            artifacts,
            wiki,
            canvas,
            docs,
            designs,
            slides,
            sheets,
            memory,
            semantic,
            home,
            link_preview_fetcher,
            photos,
            retention,
            folder_sync,
            secrets_key: cfg.secrets_key.clone(),
            secrets,
            mail,
            calendar,
            recordings,
            msg_bridge,
            media,
            connectors,
            music,
            pdf_renderer,
            youtube,
            custom_apps,
            hls_relay,
            db_studio,
            github_pr,
            war_room,
            evals,
            skill_proposals,
            checkpoints,
        })
    }

    /// Fallible synchronous constructor. Installs [`HttpEmbedder`] immediately
    /// when `VESPER_EMBED_URL` is configured (unless `VESPER_EMBED_BACKEND=local-concept`),
    /// otherwise starts with [`LocalConceptEmbedder`] and, on macOS inside a
    /// Tokio runtime, upgrades asynchronously via [`default_embedder_for_data_dir`].
    pub fn try_new(cfg: ApplicationServicesConfig) -> Result<Self, reqwest::Error> {
        let force_concept = std::env::var("VESPER_EMBED_BACKEND")
            .ok()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("local-concept"));
        let initial: Arc<dyn Embedder> =
            if !force_concept && let Some(http) = HttpEmbedder::from_env() {
                Arc::new(http)
            } else {
                Arc::new(LocalConceptEmbedder)
            };
        let swappable = Arc::new(SwappableEmbedder::new(Some(initial)));
        if cfg!(target_os = "macos")
            && !force_concept
            && HttpEmbedder::from_env().is_none()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let target = Arc::clone(&swappable);
            let dir = cfg.data_dir.clone().unwrap_or_default();
            handle.spawn(async move {
                let resolved = default_embedder_for_data_dir(&dir).await;
                let (inner, _) = resolved.current_embedder();
                target.swap(inner).await;
            });
        }
        Self::try_build_with_embedder(&cfg, swappable)
    }

    /// Builds all domain services synchronously from `cfg`.
    #[allow(clippy::expect_used)]
    pub fn new(cfg: ApplicationServicesConfig) -> Self {
        Self::try_new(cfg).expect("initialize ApplicationServices HTTP clients")
    }

    /// Async constructor that eagerly resolves [`default_embedder_for_data_dir`]
    /// before returning.
    pub async fn try_new_async(cfg: ApplicationServicesConfig) -> Result<Self, reqwest::Error> {
        let dir = cfg.data_dir.clone().unwrap_or_default();
        let embedder = default_embedder_for_data_dir(&dir).await;
        Self::try_build_with_embedder(&cfg, embedder)
    }

    /// Async constructor that eagerly resolves [`default_embedder_for_data_dir`]
    /// before returning.
    #[allow(clippy::expect_used)]
    pub async fn new_async(cfg: ApplicationServicesConfig) -> Self {
        Self::try_new_async(cfg)
            .await
            .expect("initialize ApplicationServices HTTP clients")
    }

    // -----------------------------------------------------------------------
    // Compile-time override builders (for tests and custom wiring)
    // -----------------------------------------------------------------------

    #[must_use]
    pub fn with_http_client(mut self, client: reqwest::Client) -> Self {
        self.http_client = client;
        self
    }

    #[must_use]
    pub fn with_wiki(mut self, wiki: Arc<WikiService>) -> Self {
        self.wiki = wiki;
        self
    }

    #[must_use]
    pub fn with_sheets(mut self, sheets: Arc<SheetsService>) -> Self {
        self.sheets = sheets;
        self
    }

    #[must_use]
    pub fn with_designs(mut self, designs: Arc<DesignsService>) -> Self {
        self.designs = designs;
        self
    }

    #[must_use]
    pub fn with_semantic(mut self, semantic: Arc<SemanticService>) -> Self {
        self.semantic = semantic;
        self
    }

    #[must_use]
    pub fn with_home(mut self, home: Arc<HomeService>) -> Self {
        self.home = home;
        self
    }

    #[must_use]
    pub fn with_retention(mut self, retention: Arc<RetentionService>) -> Self {
        self.retention = retention;
        self
    }

    #[must_use]
    pub fn with_folder_sync(mut self, folder_sync: Arc<FolderSyncService>) -> Self {
        self.folder_sync = folder_sync;
        self
    }

    #[must_use]
    pub fn with_mail(mut self, mail: Arc<MailService>) -> Self {
        self.mail = mail;
        self
    }

    #[must_use]
    pub fn with_calendar(mut self, calendar: Arc<CalendarService>) -> Self {
        self.calendar = calendar;
        self
    }

    #[must_use]
    pub fn with_recordings(mut self, recordings: Arc<RecordingsService>) -> Self {
        self.recordings = recordings;
        self
    }

    #[must_use]
    pub fn with_msg_bridge(mut self, msg_bridge: Arc<MsgBridgeService>) -> Self {
        self.msg_bridge = msg_bridge;
        self
    }

    #[must_use]
    pub fn with_media(mut self, media: Arc<MediaService>) -> Self {
        self.media = media;
        self
    }

    #[must_use]
    pub fn with_connectors(mut self, connectors: Option<Arc<ConnectorsService>>) -> Self {
        self.connectors = connectors;
        self
    }

    /// Rebuilds the connectors service for an updated `public_url` while
    /// reusing all other already-constructed services.
    #[must_use]
    pub fn with_public_url(mut self, pool: PgPool, public_url: &str) -> Self {
        self.connectors = ConnectorsService::new(pool, self.secrets_key.clone(), public_url)
            .ok()
            .map(Arc::new);
        self
    }

    #[must_use]
    pub fn with_music(mut self, music: Arc<MusicRunner>) -> Self {
        self.music = music;
        self
    }

    #[must_use]
    pub fn with_pdf_renderer(mut self, pdf_renderer: Arc<NativePdfRenderer>) -> Self {
        self.pdf_renderer = pdf_renderer;
        self
    }

    #[must_use]
    pub fn with_youtube(mut self, youtube: Arc<YouTubeTranscripts>) -> Self {
        self.youtube = youtube;
        self
    }

    #[must_use]
    pub fn with_custom_apps(mut self, custom_apps: Arc<CustomAppsService>) -> Self {
        self.custom_apps = custom_apps;
        self
    }

    #[must_use]
    pub fn with_db_studio(mut self, db_studio: Arc<DbStudioService>) -> Self {
        self.db_studio = db_studio;
        self
    }

    #[must_use]
    pub fn with_github_pr(mut self, github_pr: Arc<GitHubPrService>) -> Self {
        self.github_pr = github_pr;
        self
    }

    #[must_use]
    pub fn with_war_room(mut self, war_room: Arc<WarRoomService>) -> Self {
        self.war_room = war_room;
        self
    }

    #[must_use]
    pub fn with_evals(mut self, evals: Arc<EvalsService>) -> Self {
        self.evals = evals;
        self
    }

    #[must_use]
    pub fn with_skill_proposals(mut self, skill_proposals: Arc<SkillProposalsService>) -> Self {
        self.skill_proposals = skill_proposals;
        self
    }

    #[must_use]
    pub fn with_checkpoints(mut self, checkpoints: Arc<CheckpointsService>) -> Self {
        self.checkpoints = checkpoints;
        self
    }
}
