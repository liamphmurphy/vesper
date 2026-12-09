//! Port of `server/internal/media`.
//!
//! Provider-agnostic interfaces, registries, encrypted configuration service,
//! music job runner, speech quota circuit breaker, `fake` and `gemini`
//! adapters, and `looppack` video matting / Animated WebP packing.

pub mod descriptor;
pub mod errors;
pub mod looppack;
pub mod music;
pub mod provider;
pub mod providers;
pub mod registry;
pub mod service;
pub mod sniff;
pub mod speech_quota;

pub use descriptor::{Descriptor, FieldOption, FieldSpec, ResolvedConfig};
pub use errors::{ErrorKind, ProviderError, classify_error};
pub use music::{
    MAX_MUSIC_LYRICS_RUNES, MAX_MUSIC_PROMPT_RUNES, MAX_MUSIC_TITLE_RUNES, MusicRunner,
    StartChatMusicInput,
};
pub use provider::{
    ALL_CAPABILITIES, AudioClip, Capability, GeneratedImage, ImageGenerator, ImageReference,
    ImageRequest, MusicGenerator, MusicLength, MusicProgress, MusicProgressFn, MusicRequest,
    Provider, SpeechChunk, SpeechChunkFn, SpeechClip, SpeechGenerator, SpeechRequest,
    StreamingSpeechGenerator, VideoClip, VideoFrame, VideoGenerator, VideoProgress,
    VideoProgressFn, VideoRequest, Voice,
};
pub use registry::{
    AvailabilityFn, Entry, ProviderFactoryFn, Registry, register_local_mlx_placeholder,
};
pub use service::{
    CheckResult, ImageProviderStatus, ProviderView, ProvidersSnapshot, ResolveError, Service,
};
pub use sniff::{
    AUDIO_PEAK_BUCKETS, AudioInfo, MAX_CHAT_ATTACHMENT_BYTES, MAX_GENERATED_IMAGE_STORAGE_BYTES,
    audio_name_type, audio_type_from_head, generated_image_type, read_audio_info,
};
pub use speech_quota::SpeechQuota;

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use base64::Engine as _;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use uuid::Uuid;
    use vesper_core::blob;
    use vesper_core::secrets::SecretBox;

    use super::*;
    use crate::media::providers::fake::{
        self, Controller, FAKE_IMAGE_PNG, PROVIDER_ID as FAKE_ID,
        SPEECH_PROVIDER_ID as FAKE_SPEECH_ID, VIDEO_PROVIDER_ID as FAKE_VIDEO_ID, sine_wav,
    };
    use crate::media::providers::gemini::{self, GeminiProvider, Options as GeminiOptions};

    async fn setup_db() -> Option<(vesper_db::testdb::TestDb, Uuid, Uuid)> {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("testdb: {e}"),
        };
        vesper_db::seed::run(&db.pool, &vesper_db::seed::Options::default(), |_| {
            Ok::<_, std::convert::Infallible>("$test-hash".to_owned())
        })
        .await
        .expect("seed");
        let user = vesper_db::identity::get_local_user(&db.pool)
            .await
            .expect("local user")
            .expect("user exists");
        Some((db, user.workspace_id, user.id))
    }

    async fn spawn_mock_http<F, Fut>(handler: F) -> String
    where
        F: Fn(String, String, String) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = (u16, String, String)> + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let first_line = req.lines().next().unwrap_or("");
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or("GET").to_owned();
                    let path = parts.next().unwrap_or("/").to_owned();
                    let body = req
                        .split_once("\r\n\r\n")
                        .map(|(_, b)| b.to_owned())
                        .unwrap_or_default();
                    let (status, ct, resp_body) = handler(method, path, body).await;
                    let reason = match status {
                        200 => "OK",
                        401 => "Unauthorized",
                        429 => "Too Many Requests",
                        _ => "Error",
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn sniff_audio_and_images() {
        let wav = sine_wav(8000, 1);
        assert_eq!(audio_type_from_head(&wav), "audio/wav");
        let info = read_audio_info("track.wav", &wav).expect("wav info");
        assert_eq!(info.content_type, "audio/wav");
        assert_eq!(info.duration_ms, 1000);
        let peaks = info.peaks.expect("peaks");
        assert_eq!(peaks.len(), AUDIO_PEAK_BUCKETS);
        assert!(peaks.iter().any(|&p| p > 0));

        assert_eq!(generated_image_type(FAKE_IMAGE_PNG), Some("image/png"));
        assert_eq!(
            generated_image_type(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some("image/jpeg")
        );
        assert_eq!(generated_image_type(b"plain text"), None);
    }

    #[tokio::test]
    async fn service_configs_defaults_resolution_and_music_runner() {
        let Some((db, ws, user_id)) = setup_db().await else {
            return;
        };
        let key_b64 = base64::engine::general_purpose::STANDARD.encode([0x42u8; 32]);
        let sbox = Arc::new(
            SecretBox::new(&key_b64)
                .expect("secret box")
                .expect("some box"),
        );
        let secrets_svc = vesper_db::secrets::Service::new(db.pool.clone(), Some(sbox));

        let reg = Arc::new(Registry::new());
        let ctrl = Controller::new();
        fake::register(&reg, Arc::clone(&ctrl));
        fake::register_video(&reg, Arc::clone(&ctrl));
        fake::register_speech(&reg, Arc::clone(&ctrl));
        fake::register_image(&reg, "gemini", Arc::clone(&ctrl));
        register_local_mlx_placeholder(&reg);

        let svc = Service {
            pool: db.pool.clone(),
            secrets: Some(secrets_svc),
            registry: Some(Arc::clone(&reg)),
            speech_quota: Some(SpeechQuota::new()),
        };

        // Initially unavailable until API key is saved.
        let snap = svc.list_providers(ws).await.expect("list");
        assert_eq!(snap.providers.len(), 5);
        assert!(snap.defaults.is_empty());

        let view = svc
            .save_provider(
                ws,
                FAKE_ID,
                Some(true),
                &HashMap::from([("mode".to_owned(), "slow".to_owned())]),
                &HashMap::from([("api_key".to_owned(), "secret-123".to_owned())]),
            )
            .await
            .expect("save fake");
        assert!(view.available);
        assert_eq!(view.settings.get("mode").map(String::as_str), Some("slow"));
        assert_eq!(view.secrets_set.get("api_key"), Some(&true));

        // Auto-selected as default for music.
        let snap = svc.list_providers(ws).await.expect("list after save");
        assert_eq!(
            snap.defaults.get(&Capability::Music).map(String::as_str),
            Some(FAKE_ID)
        );

        let check = svc.check_provider(ws, FAKE_ID).await.expect("check");
        assert!(check.ok);

        // Save image + speech + video providers and resolve them.
        svc.save_provider(
            ws,
            "gemini",
            Some(true),
            &HashMap::new(),
            &HashMap::from([("api_key".to_owned(), "img-key".to_owned())]),
        )
        .await
        .expect("save image");
        let img_status = svc.image_provider_status(ws, "gemini").await;
        assert!(img_status.available);
        assert_eq!(img_status.model, "fake-nano-banana");

        svc.save_provider(
            ws,
            FAKE_VIDEO_ID,
            Some(true),
            &HashMap::new(),
            &HashMap::from([("api_key".to_owned(), "vid-key".to_owned())]),
        )
        .await
        .expect("save video");
        let (vgen, _) = svc.resolve_video(ws, "").await.expect("resolve video");
        let vclip = vgen
            .generate_video(
                VideoRequest {
                    prompt: "sunset".into(),
                    duration_sec: 4,
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("gen video");
        assert_eq!(vclip.duration_ms, 4000);

        svc.save_provider(
            ws,
            FAKE_SPEECH_ID,
            Some(true),
            &HashMap::new(),
            &HashMap::from([("api_key".to_owned(), "sp-key".to_owned())]),
        )
        .await
        .expect("save speech");
        let (sgen, _) = svc.resolve_speech(ws).await.expect("resolve speech");
        let sclip = sgen
            .generate_speech(SpeechRequest {
                text: "Hello world.".into(),
                ..Default::default()
            })
            .await
            .expect("gen speech");
        assert_eq!(sclip.content_type, "audio/wav");

        // MusicRunner sync execution with blob store + Library item creation.
        let agent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Test Agent', 'test-agent') RETURNING id",
        )
        .bind(ws)
        .fetch_one(&db.pool)
        .await
        .expect("agent");
        let chat_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model) VALUES ($1, 'Music Chat', $2, $3, 'claude', 'sonnet') RETURNING id",
        )
        .bind(ws)
        .bind(user_id)
        .bind(agent_id)
        .fetch_one(&db.pool)
        .await
        .expect("chat session");

        let blob_dir = tempfile::tempdir().expect("tempdir");
        let blobs = Arc::new(blob::Store::with_dir(
            blob_dir.path(),
            vec!["artifacts".to_owned()],
        ));
        blobs.ensure_buckets().await.expect("buckets");

        let runner = MusicRunner::new(svc.clone(), db.pool.clone(), Some(blobs), "artifacts");
        let done = runner
            .run_sync(StartChatMusicInput {
                workspace_id: ws,
                user_id,
                chat_id,
                run_id: None,
                turn_id: None,
                persona_id: None,
                title: "Midnight Lo-Fi".into(),
                prompt: "Warm lo-fi hip hop beat".into(),
                lyrics: String::new(),
                instrumental: true,
                length: MusicLength::Clip,
                provider_id: String::new(),
            })
            .await
            .expect("run_sync");
        assert_eq!(done.state, "done");
        assert_eq!(done.percent, 100);
        assert!(done.library_item_id.is_some());
        assert!(done.output_blob_key.is_some());

        // Clear secret and confirm unavailable.
        svc.clear_provider_secret(ws, FAKE_ID, "api_key")
            .await
            .expect("clear secret");
        let check2 = svc
            .check_provider(ws, FAKE_ID)
            .await
            .expect("check after clear");
        assert!(!check2.ok);

        runner.close().await;
        db.close().await;
    }

    #[tokio::test]
    async fn gemini_rest_and_sse_adapters() {
        let wav_b64 = base64::engine::general_purpose::STANDARD.encode(sine_wav(24_000, 1));
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(FAKE_IMAGE_PNG);
        let mp4_b64 =
            base64::engine::general_purpose::STANDARD.encode(b"\x00\x00\x00\x18ftypmp42rest");
        let polls = Arc::new(Mutex::new(0usize));

        let polls_bg = Arc::clone(&polls);
        let wav_b64_bg = wav_b64.clone();
        let png_b64_bg = png_b64.clone();
        let mp4_b64_bg = mp4_b64.clone();

        let base = spawn_mock_http(move |method, path, body| {
            let polls_bg = Arc::clone(&polls_bg);
            let wav_b64_bg = wav_b64_bg.clone();
            let png_b64_bg = png_b64_bg.clone();
            let mp4_b64_bg = mp4_b64_bg.clone();
            async move {
                if path.starts_with("/v1beta/models?pageSize=1") {
                    return (200, "application/json".into(), r#"{"models":[]}"#.into());
                }
                if path == "/v1beta/interactions" && method == "POST" {
                    if body.contains("lyria") {
                        return (
                            200,
                            "application/json".into(),
                            r#"{"id":"inter_music_1","status":"in_progress"}"#.into(),
                        );
                    }
                    return (
                        200,
                        "application/json".into(),
                        format!(
                            r#"{{"id":"inter_vid_1","status":"completed","output_video":{{"data":"{mp4_b64_bg}","mime_type":"video/mp4"}}}}"#
                        ),
                    );
                }
                if path == "/v1beta/interactions/inter_music_1" {
                    let mut p = polls_bg.lock().unwrap();
                    *p += 1;
                    return (
                        200,
                        "application/json".into(),
                        format!(
                            r#"{{"id":"inter_music_1","status":"completed","output_audio":{{"data":"{wav_b64_bg}","mime_type":"audio/wav"}},"output_text":"la la la"}}"#
                        ),
                    );
                }
                if path.contains(":generateContent") && path.contains("image") {
                    return (
                        200,
                        "application/json".into(),
                        format!(
                            r#"{{"candidates":[{{"content":{{"parts":[{{"inlineData":{{"mimeType":"image/png","data":"{png_b64_bg}"}}}}]}}}}]}}"#
                        ),
                    );
                }
                if path.contains(":generateContent") && path.contains("tts") {
                    return (
                        200,
                        "application/json".into(),
                        format!(
                            r#"{{"candidates":[{{"content":{{"parts":[{{"inlineData":{{"mimeType":"audio/wav","data":"{wav_b64_bg}"}}}}]}}}}]}}"#
                        ),
                    );
                }
                if path.contains(":streamGenerateContent") {
                    let chunk1 = base64::engine::general_purpose::STANDARD.encode([1u8, 2, 3, 4]);
                    let chunk2 = base64::engine::general_purpose::STANDARD.encode([5u8, 6, 7, 8]);
                    let sse = format!(
                        "data: {{\"candidates\":[{{\"content\":{{\"parts\":[{{\"inlineData\":{{\"mimeType\":\"audio/L16;codec=pcm;rate=24000\",\"data\":\"{chunk1}\"}}}}]}}}}]}}\n\n\
                         data: {{\"candidates\":[{{\"content\":{{\"parts\":[{{\"inlineData\":{{\"mimeType\":\"audio/L16;codec=pcm;rate=24000\",\"data\":\"{chunk2}\"}}}}]}}}}]}}\n\n"
                    );
                    return (200, "text/event-stream".into(), sse);
                }
                (404, "text/plain".into(), "not found".into())
            }
        })
        .await;

        let cfg = ResolvedConfig {
            settings: HashMap::new(),
            secrets: HashMap::from([("api_key".to_owned(), "AIza-test-secret".to_owned())]),
        };
        let prov = GeminiProvider::new(
            cfg,
            GeminiOptions {
                base_url: Some(base),
                http_client: None,
                poll_interval: Duration::from_millis(10),
            },
        );

        prov.check().await.expect("check");

        let clip = prov
            .generate_music(
                MusicRequest {
                    prompt: "jazz piano".into(),
                    length: MusicLength::Clip,
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("music");
        assert_eq!(clip.content_type, "audio/wav");
        assert_eq!(clip.generated_lyrics, "la la la");
        assert_eq!(*polls.lock().unwrap(), 1);

        let img = prov
            .generate_image(ImageRequest {
                prompt: "a lighthouse".into(),
                ..Default::default()
            })
            .await
            .expect("image");
        assert_eq!(img.content_type, "image/png");
        assert_eq!(img.data, FAKE_IMAGE_PNG);

        let speech = prov
            .generate_speech(SpeechRequest {
                text: "Good morning.".into(),
                style: "warm".into(),
                ..Default::default()
            })
            .await
            .expect("speech");
        assert_eq!(speech.content_type, "audio/wav");
        assert!(speech.duration_ms > 0);

        let streamed_chunks = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let sc = Arc::clone(&streamed_chunks);
        let streamed = prov
            .stream_speech(
                SpeechRequest {
                    text: "Streaming hello.".into(),
                    ..Default::default()
                },
                Some(Box::new(move |ch| {
                    sc.lock().unwrap().push(ch.pcm);
                    Ok(())
                })),
            )
            .await
            .expect("stream speech");
        assert_eq!(streamed.content_type, "audio/wav");
        assert_eq!(streamed_chunks.lock().unwrap().len(), 2);

        let vid = prov
            .generate_video(
                VideoRequest {
                    prompt: "ocean waves".into(),
                    duration_sec: 5,
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("video");
        assert_eq!(vid.content_type, "video/mp4");
        assert_eq!(vid.interaction_id, "inter_vid_1");

        // Verify 429 quota parsing + API key scrubbing.
        let err_429 = prov.map_http_error(
            429,
            Duration::ZERO,
            r#"{"error":{"message":"Quota exceeded for key AIza-test-secret","status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaId":"GenerateRequestsPerMinutePerProjectPerModel","quotaValue":"15","quotaDimensions":{"model":"gemini-3.8-flash-tts"}}]},{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"12.4s"}]}}"#,
        );
        assert_eq!(err_429.kind, ErrorKind::RateLimit);
        assert_eq!(err_429.retry_after, Duration::from_secs(13));
        assert!(!err_429.to_string().contains("AIza-test-secret"));
        assert!(
            !err_429
                .detail
                .as_deref()
                .unwrap_or("")
                .contains("AIza-test-secret")
        );

        // Verify descriptor has expected models & capabilities.
        let desc = gemini::descriptor();
        assert!(desc.supports(Capability::Image));
        assert!(desc.supports(Capability::Music));
        assert!(desc.supports(Capability::Video));
        assert!(desc.supports(Capability::Tts));
    }
}
