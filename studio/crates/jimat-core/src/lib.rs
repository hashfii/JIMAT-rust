pub mod asset_loader;
pub mod audio_player;
pub mod capcut_packager;
pub mod crash_guard;
pub mod document_reader;
pub mod gated_ports;
pub mod settings;
pub mod timestamp_engine;
pub mod tts_bridge;
pub mod video_cutter;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn version() -> &'static str {
    APP_VERSION
}

#[cfg(test)]
mod tests {
    use crate::capcut_packager::{
        CapCutRow, build_capcut_rows, export_master_vo_track, read_wav_duration, write_capcut_csv,
        write_capcut_srt, write_capcut_summary,
    };
    use crate::crash_guard::write_text_atomic;
    use crate::document_reader::read_document;
    use crate::gated_ports::{classify_gpu, normalize_tts_text, parse_pause_markers_typed};
    use crate::settings::{AppSettings, ProjectData, load_project, load_settings, save_project, save_settings};
    use crate::timestamp_engine::{
        TimestampSegment, auto_fix_segments, extract_from_script, format_manifest_txt,
        parse_manifest_txt, validate_segments,
    };
    use crate::tts_bridge::{
        find_python_exe, find_setup_script, find_worker_script, recommended_voice_workers,
    };
    use crate::video_cutter::{
        EncoderProfile, GpuAdapterInfo, build_cut_plan, compute_310_chunks,
        compute_autofit_take_skip, detect_encoder_profile, escape_concat_path, find_ffmpeg,
        get_recommended_workers, hwaccel_candidates_for_encoder, max_gpu_slots,
        max_gpu_slots_adaptive, parse_ffmpeg_progress_line, probe_hw_decoder_for_video,
        resolve_encoder_from_profile, sanitize_crop_box, sort_gpu_adapters,
    };
    use hound::{SampleFormat, WavSpec, WavWriter};
    use std::collections::{BTreeMap, HashMap};
    use std::path::PathBuf;

    #[test]
    fn test_gated_text_normalizer_and_pause_parser() {
        let mut glossary = BTreeMap::new();
        glossary.insert("TGF".to_string(), "The Great Flood".to_string());
        let out = normalize_tts_text("Kode 007 hubungi 0812 dalam TGF.", Some(&glossary));
        assert!(out.contains("nol nol tujuh"), "got: {out}");
        assert!(out.contains("nol delapan satu dua"), "got: {out}");
        assert!(out.contains("The Great Flood"), "got: {out}");

        let chunks = parse_pause_markers_typed("Halo dunia [PAUSE:1.5] selamat datang.");
        assert_eq!(chunks.len(), 2);
        assert!((chunks[0].pause_after_sec - 1.5).abs() < 0.01);
    }

    #[test]
    fn test_timestamp_extraction_validation_and_manifest_roundtrip() {
        let sample = "\
00:00 - 00:12 Membuka adegan dengan aksi menegangkan di kota.
00:12 - 00:18 [VISUAL]
00:25 - 00:18 Segmen terbalik untuk diuji auto fix.
";
        let ext = extract_from_script(sample, 30.0, true, false);
        assert_eq!(ext.segments.len(), 3);
        let val_bad = validate_segments(&ext.segments);
        assert!(!val_bad.ok);

        let (fixed, logs) = auto_fix_segments(&ext.segments);
        assert!(!logs.is_empty());
        let val_ok = validate_segments(&fixed);
        assert!(val_ok.ok, "issues: {:?}", val_ok.issues);

        let txt = format_manifest_txt(&fixed);
        let parsed = parse_manifest_txt(&txt);
        assert_eq!(parsed.len(), fixed.len());
    }

    #[test]
    fn test_310_and_autofit_safety() {
        let chunks = compute_310_chunks(0.0, 35.0, 3.0, 10.0);
        assert_eq!(chunks.len(), 3);
        let inf_chunks = compute_310_chunks(0.0, f64::INFINITY, 3.0, 10.0);
        assert!(inf_chunks.is_empty());

        let (take, skip) = compute_autofit_take_skip(40.0, 10.0, 3.0, 10.0, 0.15);
        assert!(take >= 1.2 && skip > 0.0);
    }

    #[test]
    fn test_real_docx_script_if_present() {
        let docx = PathBuf::from(
            r"d:\Hashfi\Projects\TOOLS-YOGA\JIMAT\01_INPUT\skrip\Copy of The Great Flood (2025) — Alur Action Yoga.docx",
        );
        if !docx.is_file() {
            return;
        }
        let doc = read_document(&docx).expect("should read docx");
        assert_eq!(doc.format, "DOCX");
        assert!(!doc.text.trim().is_empty());

        let ext = extract_from_script(&doc.text, 30.0, true, false);
        assert_eq!(
            ext.segments.len(),
            38,
            "expected 38 segments from The Great Flood DOCX, got {}",
            ext.segments.len()
        );
        let val = validate_segments(&ext.segments);
        assert!(val.errors == 0, "unexpected errors: {:?}", val.issues);
    }

    #[test]
    fn test_capcut_export_and_wav_merge() {
        let tmp = std::env::temp_dir().join(format!("jimat_core_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let v_dir = tmp.join("01_VIDEO_CLIPS");
        let a_dir = tmp.join("02_VOICE_OVER");
        std::fs::create_dir_all(&v_dir).unwrap();
        std::fs::create_dir_all(&a_dir).unwrap();

        // Buat 2 WAV sintetis 0.5 detik
        let spec = WavSpec {
            channels: 1,
            sample_rate: 24_000,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        for name in ["Part_001.wav", "Part_002.wav"] {
            let p = a_dir.join(name);
            let mut w = WavWriter::create(&p, spec).unwrap();
            for _ in 0..12_000 {
                w.write_sample(1000_i16).unwrap();
            }
            w.finalize().unwrap();
            let d = read_wav_duration(&p).unwrap();
            assert!((d - 0.5).abs() < 0.02);
        }

        let ext = extract_from_script(
            "00:00 - 00:05 Paragraf pertama.\n00:05 - 00:10 Paragraf kedua.\n",
            30.0,
            true,
            false,
        );
        let plan = build_cut_plan(&ext.segments, &v_dir, Some(60.0), &Default::default());
        assert_eq!(plan.len(), 2);

        let rows = build_capcut_rows(&ext.segments, &v_dir, &a_dir, 3.0, 10.0, 1.0, false, None);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].vo_exists);

        let csv_p = write_capcut_csv(&tmp.join("CAPCUT_SUMMARY.csv"), &rows).unwrap();
        let srt_p = write_capcut_srt(&tmp.join("TIMELINE_NASKAH.srt"), &ext.segments, &rows, 250).unwrap();
        let md_p = write_capcut_summary(&tmp.join("CAPCUT_SUMMARY.md"), &rows).unwrap();
        let master = export_master_vo_track(&tmp.join("MASTER_VO.wav"), &rows, 250).unwrap();

        assert!(csv_p.is_file() && srt_p.is_file() && md_p.is_file());
        let master_dur = read_wav_duration(&master).unwrap();
        assert!((master_dur - 1.25).abs() < 0.05, "master_dur: {master_dur}");

        // Settings & project roundtrip
        let mut settings = AppSettings::default();
        settings.video_crf = 20;
        save_settings(&tmp, &settings).unwrap();
        let loaded_s = load_settings(&tmp);
        assert_eq!(loaded_s.video_crf, 20);

        let proj_path = tmp.join("test_project.json");
        let mut proj = ProjectData::default();
        proj.name = "Uji Studio".to_string();
        proj.segments = ext.segments;
        save_project(&proj_path, proj).unwrap();
        let loaded_p = load_project(&proj_path).unwrap();
        assert_eq!(loaded_p.name, "Uji Studio");
        assert_eq!(loaded_p.segments.len(), 2);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_ffmpeg_progress_parser_and_multithreaded_scaling() {
        assert_eq!(parse_ffmpeg_progress_line("out_time_us=2500000"), Some(2.5));
        assert_eq!(parse_ffmpeg_progress_line("out_time_ms=1250000"), Some(1.25));
        let t = parse_ffmpeg_progress_line("out_time=00:01:30.500000").unwrap();
        assert!((t - 90.5).abs() < 1e-4, "got: {t}");
        assert_eq!(parse_ffmpeg_progress_line("out_time_us=N/A"), None);
        assert_eq!(parse_ffmpeg_progress_line("fps=60.0"), None);

        assert_eq!(max_gpu_slots("h264_nvenc"), 5);
        assert_eq!(max_gpu_slots("h264_amf"), 4);
        assert_eq!(max_gpu_slots("libx264"), 0);

        let w_gpu_max = get_recommended_workers("h264_amf", 0, true, true);
        let w_gpu_bal = get_recommended_workers("h264_amf", 0, false, false);
        assert!(w_gpu_max >= w_gpu_bal);
        assert_eq!(get_recommended_workers("h264_amf", 10, true, true), 10);

        let w_cpu_max = get_recommended_workers("libx264", 0, true, true);
        let w_cpu_bal = get_recommended_workers("libx264", 0, false, false);
        assert!(w_cpu_max >= w_cpu_bal);

        assert!(recommended_voice_workers("draft", 0, true) >= 3);
        assert_eq!(recommended_voice_workers("draft", 6, true), 6);
        assert!(recommended_voice_workers("voxcpm2", 0, true) >= 1);

        // Pastikan file settings JSON lama tanpa field baru tetap ter-deserialize memakai default true/0
        let legacy: AppSettings = serde_json::from_str(r#"{"video_crf":21}"#).unwrap();
        assert_eq!(legacy.video_crf, 21);
        assert!(legacy.video_max_performance);
        assert!(legacy.video_hybrid_gpu_cpu);
        assert_eq!(legacy.voice_workers, 0);
    }

    #[test]
    fn test_security_hardening_and_atomic_write() {
        use std::sync::Arc;

        // 1. Validasi crop_box menolak filter injection FFmpeg
        assert_eq!(
            sanitize_crop_box("1920:1024:0:28"),
            Some("1920:1024:0:28".to_string())
        );
        assert_eq!(
            sanitize_crop_box("1920:1024:0:28,format=yuv420p"),
            None
        );
        assert_eq!(sanitize_crop_box("1920:1024:0"), None);
        assert_eq!(sanitize_crop_box("8:8:0:0"), None);

        // 2. Escape concat path menolak newline injection dan meng-escape tanda kutip tunggal
        let ok_esc = escape_concat_path(std::path::Path::new("D:\\Clips\\part's 01.mp4")).unwrap();
        assert_eq!(ok_esc, "D:/Clips/part'\\''s 01.mp4");
        assert!(escape_concat_path(std::path::Path::new("D:\\Clips\\bad\nfile.mp4")).is_err());
        assert!(escape_concat_path(std::path::Path::new("D:\\Clips\\bad\rfile.mp4")).is_err());

        // 3. Atomic write paralel oleh banyak thread tidak boleh gagal atau menghasilkan file korup
        let tmp = std::env::temp_dir().join(format!("jimat_atomic_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let target = Arc::new(tmp.join("concurrent.json"));

        let mut handles = Vec::new();
        for tid in 0..8 {
            let t = Arc::clone(&target);
            handles.push(std::thread::spawn(move || {
                for iter in 0..5 {
                    let body = format!("{{\"thread\":{tid},\"iter\":{iter}}}");
                    write_text_atomic(&t, &body).expect("write_text_atomic concurrent");
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let final_txt = std::fs::read_to_string(&*target).unwrap();
        assert!(final_txt.starts_with('{') && final_txt.ends_with('}'));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_capcut_srt_preserves_narration_with_visual_gaps_and_master_vo_sync() {
        let tmp = std::env::temp_dir().join(format!("jimat_sync_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let a_dir = tmp.join("02_AUDIO_VO");
        std::fs::create_dir_all(&a_dir).unwrap();

        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 24000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        for name in ["Part_001.wav", "Part_002.wav"] {
            let mut w = hound::WavWriter::create(a_dir.join(name), spec).unwrap();
            for _ in 0..12000 {
                w.write_sample(1000i16).unwrap(); // 0.50 detik per VO
            }
            w.finalize().unwrap();
        }

        let segs = vec![
            TimestampSegment {
                part_number: 1,
                kind: "narration".to_string(),
                start: "00:00".to_string(),
                end: "00:05".to_string(),
                start_sec: 0.0,
                end_sec: 5.0,
                cut_mode: "full".to_string(),
                narration: "Narasi satu.".to_string(),
                status: "active".to_string(),
                ..Default::default()
            },
            TimestampSegment {
                part_number: 1,
                kind: "visual_gap".to_string(),
                start: "00:05".to_string(),
                end: "00:08".to_string(),
                start_sec: 5.0,
                end_sec: 8.0,
                cut_mode: "full".to_string(),
                narration: String::new(),
                status: "active".to_string(),
                ..Default::default()
            },
            TimestampSegment {
                part_number: 2,
                kind: "narration".to_string(),
                start: "00:08".to_string(),
                end: "00:12".to_string(),
                start_sec: 8.0,
                end_sec: 12.0,
                cut_mode: "full".to_string(),
                narration: "Narasi dua.".to_string(),
                status: "active".to_string(),
                ..Default::default()
            },
        ];

        let rows = vec![
            CapCutRow {
                part_number: 1,
                file_stem: "Part_001".to_string(),
                kind: "narration".to_string(),
                video_exists: true,
                video_duration: 2.0,
                vo_exists: true,
                vo_duration: 0.5,
                audio_files: vec![a_dir.join("Part_001.wav")],
                ..Default::default()
            },
            CapCutRow {
                part_number: 1,
                file_stem: "Part_001_VISUAL".to_string(),
                kind: "visual_gap".to_string(),
                video_exists: true,
                video_duration: 3.0,
                vo_exists: false,
                vo_duration: 0.0,
                ..Default::default()
            },
            CapCutRow {
                part_number: 2,
                file_stem: "Part_002".to_string(),
                kind: "narration".to_string(),
                video_exists: true,
                video_duration: 1.5,
                vo_exists: true,
                vo_duration: 0.5,
                audio_files: vec![a_dir.join("Part_002.wav")],
                ..Default::default()
            },
        ];

        let srt_p = write_capcut_srt(&tmp.join("TIMELINE_NASKAH.srt"), &segs, &rows, 250).unwrap();
        let srt_txt = std::fs::read_to_string(&srt_p).unwrap();
        assert!(srt_txt.contains("Narasi satu."), "SRT harus memuat Narasi satu: {srt_txt}");
        assert!(srt_txt.contains("Narasi dua."), "SRT harus memuat Narasi dua: {srt_txt}");

        let master = export_master_vo_track(&tmp.join("MASTER_VO.wav"), &rows, 250).unwrap();
        let master_dur = read_wav_duration(&master).unwrap();
        // Total video timeline = 2.0 + 3.0 + 1.5 = 6.5 detik (bukan 1.25 detik yang drift)
        assert!(
            (master_dur - 6.5).abs() < 0.05,
            "Master VO harus tersinkronisasi 6.5s dengan timeline video, dapat: {master_dur}"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_gpu_switching_and_encoder_resolution() {
        // 1. Klasifikasi GPU lintas vendor, tier (dGPU vs iGPU), & virtual display rejection
        let nv = classify_gpu("NVIDIA GeForce RTX 4060", Some("NVIDIA"), Some(8_000_000_000)).unwrap();
        assert_eq!(nv.encoder, "h264_nvenc");
        assert_eq!(nv.hwaccel, "cuda");
        assert_eq!(nv.tier, 1);

        let quadro = classify_gpu("NVIDIA Quadro RTX 4000", Some("NVIDIA"), Some(8_000_000_000)).unwrap();
        assert_eq!(quadro.encoder, "h264_nvenc");
        assert_eq!(quadro.tier, 1);

        let amd_rx = classify_gpu("AMD Radeon RX 6600", Some("AMD"), Some(8_573_157_376)).unwrap();
        assert_eq!(amd_rx.encoder, "h264_amf");
        assert_eq!(amd_rx.hwaccel, "d3d11va");
        assert_eq!(amd_rx.tier, 1);

        let amd_rx_compact = classify_gpu("AMD Radeon RX6600", Some("AMD"), Some(4_000_000_000)).unwrap();
        assert_eq!(amd_rx_compact.encoder, "h264_amf");
        assert_eq!(amd_rx_compact.tier, 1);

        let amd_pro = classify_gpu("AMD Radeon Pro W6800", Some("AMD"), Some(16_000_000_000)).unwrap();
        assert_eq!(amd_pro.tier, 1);

        let amd_igpu = classify_gpu("AMD Radeon(TM) Graphics", Some("AMD"), Some(512_000_000)).unwrap();
        assert_eq!(amd_igpu.encoder, "h264_amf");
        assert_eq!(amd_igpu.tier, 2);

        let amd_780m = classify_gpu("AMD Radeon 780M", Some("AMD"), Some(4_000_000_000)).unwrap();
        assert_eq!(amd_780m.encoder, "h264_amf");
        assert_eq!(amd_780m.tier, 2);

        let intel_a770 = classify_gpu("Intel Arc A770 Graphics", Some("Intel"), Some(16_000_000_000)).unwrap();
        assert_eq!(intel_a770.encoder, "h264_qsv");
        assert_eq!(intel_a770.hwaccel, "d3d11va");
        assert_eq!(intel_a770.tier, 1);

        let intel_b580 = classify_gpu("Intel Arc B580", Some("Intel"), Some(12_000_000_000)).unwrap();
        assert_eq!(intel_b580.tier, 1);

        let intel_uhd = classify_gpu("Intel(R) UHD Graphics 770", Some("Intel"), Some(1_000_000_000)).unwrap();
        assert_eq!(intel_uhd.encoder, "h264_qsv");
        assert_eq!(intel_uhd.tier, 2);

        assert!(classify_gpu("Microsoft Basic Render Driver", None, None).is_none());
        assert!(classify_gpu("Parsec Virtual Display Adapter", None, None).is_none());

        // 2. Pengurutan Dual-GPU: Tier 1 dGPU selalu di atas Tier 2 iGPU
        let mut dual = vec![
            GpuAdapterInfo {
                name: intel_uhd.name.clone(),
                vendor: intel_uhd.vendor.clone(),
                tier: intel_uhd.tier,
                tier_label: intel_uhd.tier_label.clone(),
                encoder: intel_uhd.encoder.clone(),
                hwaccel: intel_uhd.hwaccel.clone(),
                vram_bytes: intel_uhd.vram_bytes,
            },
            GpuAdapterInfo {
                name: amd_rx.name.clone(),
                vendor: amd_rx.vendor.clone(),
                tier: amd_rx.tier,
                tier_label: amd_rx.tier_label.clone(),
                encoder: amd_rx.encoder.clone(),
                hwaccel: amd_rx.hwaccel.clone(),
                vram_bytes: amd_rx.vram_bytes,
            },
        ];
        sort_gpu_adapters(&mut dual);
        assert_eq!(dual[0].encoder, "h264_amf");
        assert_eq!(dual[0].tier, 1);

        // 3. Auto-heal saat setting proyek pindah antar GPU
        let amd_only_profile = EncoderProfile {
            selected: "h264_amf".to_string(),
            selected_gpu: "AMD Radeon RX 6600".to_string(),
            selected_tier: "GPU Dedikasi".to_string(),
            selected_hwaccel: "d3d11va".to_string(),
            reason: "Test AMD".to_string(),
            available: vec!["h264_amf".to_string(), "libx264".to_string()],
            benchmarks: HashMap::new(),
            gpus: vec![
                dual[0].clone(),
                GpuAdapterInfo {
                    name: "AMD Radeon RX 6400".to_string(),
                    vendor: "amd".to_string(),
                    tier: 1,
                    tier_label: "GPU Dedikasi".to_string(),
                    encoder: "h264_amf".to_string(),
                    hwaccel: "d3d11va".to_string(),
                    vram_bytes: 4_000_000_000,
                },
            ],
        };
        let (enc_healed, notice) = resolve_encoder_from_profile("h264_nvenc", &amd_only_profile);
        assert_eq!(enc_healed, "h264_amf");
        assert!(notice.is_some());

        let cpu_only_profile = EncoderProfile {
            selected: "libx264".to_string(),
            selected_gpu: "CPU".to_string(),
            selected_tier: "CPU".to_string(),
            selected_hwaccel: String::new(),
            reason: "CPU only".to_string(),
            available: vec!["libx264".to_string()],
            benchmarks: HashMap::new(),
            gpus: Vec::new(),
        };
        let (enc_cpu_healed, notice_cpu) = resolve_encoder_from_profile("h264_amf", &cpu_only_profile);
        assert_eq!(enc_cpu_healed, "libx264");
        assert!(notice_cpu.is_some());

        let (enc_explicit_cpu, notice_explicit) =
            resolve_encoder_from_profile("libx264", &amd_only_profile);
        assert_eq!(enc_explicit_cpu, "libx264");
        assert!(notice_explicit.is_none());

        // 4. Kandidat HW decode & adaptive GPU slots
        if cfg!(windows) {
            assert_eq!(hwaccel_candidates_for_encoder("h264_nvenc"), &["cuda", "d3d11va", "dxva2"]);
            assert_eq!(hwaccel_candidates_for_encoder("h264_amf"), &["d3d11va", "dxva2"]);
            assert_eq!(hwaccel_candidates_for_encoder("h264_qsv"), &["d3d11va", "dxva2"]);
            assert!(hwaccel_candidates_for_encoder("libx264").is_empty());
        }

        // RX 6600 (8 GB) -> 4 slot penuh
        assert_eq!(max_gpu_slots_adaptive("h264_amf", &amd_only_profile), 4);
        // iGPU -> 2 slot, dGPU 4GB VRAM -> 2 (AMF/QSV) atau 3 (NVENC)
        let igpu_prof = EncoderProfile {
            selected: "h264_qsv".to_string(),
            selected_gpu: intel_uhd.name.clone(),
            selected_tier: "iGPU".to_string(),
            selected_hwaccel: "d3d11va".to_string(),
            reason: "iGPU".to_string(),
            available: vec!["h264_qsv".to_string(), "libx264".to_string()],
            benchmarks: HashMap::new(),
            gpus: vec![dual[1].clone()],
        };
        assert_eq!(max_gpu_slots_adaptive("h264_qsv", &igpu_prof), 2);
        let nv_4gb_prof = EncoderProfile {
            selected: "h264_nvenc".to_string(),
            selected_gpu: "NVIDIA GTX 1650".to_string(),
            selected_tier: "GPU Dedikasi".to_string(),
            selected_hwaccel: "cuda".to_string(),
            reason: "4GB".to_string(),
            available: vec!["h264_nvenc".to_string(), "libx264".to_string()],
            benchmarks: HashMap::new(),
            gpus: vec![GpuAdapterInfo {
                name: "NVIDIA GeForce GTX 1650".to_string(),
                vendor: "nvidia".to_string(),
                tier: 1,
                tier_label: "GPU Dedikasi".to_string(),
                encoder: "h264_nvenc".to_string(),
                hwaccel: "cuda".to_string(),
                vram_bytes: 4_000_000_000,
            }],
        };
        assert_eq!(max_gpu_slots_adaptive("h264_nvenc", &nv_4gb_prof), 3);

        // 5. Live host probe: verifikasi deteksi nyata pada host saat ini
        let live_prof = detect_encoder_profile(None, true);
        assert!(live_prof.available.contains(&"libx264".to_string()));
        if cfg!(windows)
            && live_prof.gpus.iter().any(|g| g.name.contains("RX 6600"))
            && find_ffmpeg(None).is_some()
        {
            assert_eq!(live_prof.selected, "h264_amf");
            assert!(!live_prof.available.contains(&"h264_nvenc".to_string()));
            assert!(!live_prof.available.contains(&"h264_qsv".to_string()));
            if let Some(ffmpeg) = find_ffmpeg(None) {
                let sample = PathBuf::from(r"d:\Hashfi\Projects\TOOLS-YOGA\JIMAT\01_INPUT\video\TGF.mp4");
                if sample.is_file() {
                    let dec = probe_hw_decoder_for_video(&ffmpeg, &sample, "h264_amf", None);
                    assert_eq!(dec.as_deref(), Some("d3d11va"));
                }
            }
        }
    }

    #[test]
    fn test_tts_venv_and_setup_discovery_across_subfolders() {
        let tmp = std::env::temp_dir().join(format!("jimat_venv_disc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let parent_jimat = tmp.join("JIMAT");
        let sub_new = parent_jimat.join("NEW");
        let py_exe = parent_jimat
            .join("app")
            .join(".venv")
            .join("Scripts")
            .join("python.exe");
        let worker_py = parent_jimat.join("app").join("engine").join("tts_worker.py");
        let setup_bat = sub_new.join("Setup_Voice_AI.bat");

        std::fs::create_dir_all(py_exe.parent().unwrap()).unwrap();
        std::fs::create_dir_all(worker_py.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&sub_new).unwrap();
        std::fs::write(&py_exe, b"stub").unwrap();
        std::fs::write(&worker_py, b"# stub").unwrap();
        std::fs::write(&setup_bat, b"@echo off\r\n").unwrap();

        assert_eq!(find_python_exe(&sub_new).as_deref(), Some(py_exe.as_path()));
        assert_eq!(find_worker_script(&sub_new).as_deref(), Some(worker_py.as_path()));
        assert_eq!(find_setup_script(&sub_new).as_deref(), Some(setup_bat.as_path()));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
