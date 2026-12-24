use super::*;

fn env_from<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |key| {
        pairs
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| (*v).to_owned())
    }
}

#[test]
fn sanitize_strips_markdown_links_code_and_emoji() {
    assert_eq!(
        sanitize_for_speech("**Hola** `mundo` [enlace](https://ejemplo) 😀"),
        "Hola mundo enlace"
    );
    assert_eq!(
        sanitize_for_speech("![img](x.png) **negra** [txt](u) ***triple***"),
        "img negra txt triple"
    );
}

#[test]
fn sanitize_removes_fences_but_keeps_spanish_punctuation() {
    assert_eq!(
        sanitize_for_speech("Título\n```python\nignorar\n```\n> ¿Qué tal?\n- primera\n2) segunda"),
        "Título ¿Qué tal? primera segunda"
    );
    assert_eq!(
        sanitize_for_speech("  mucho   espacio\t y ¡Ay! ¿Sí? á é ü — ok  "),
        "mucho espacio y ¡Ay! ¿Sí? á é ü — ok"
    );
}

#[test]
fn sanitize_emphasis_and_symbol_ranges() {
    assert_eq!(
        sanitize_for_speech("*énfasis* y ~tachado~ y _sub_ ❤ ⏱️ (c) 2025"),
        "énfasis y tachado y sub (c) 2025"
    );
    // Python's (?<![\\w*]) lookbehind: mid-word asterisks stay literal.
    assert_eq!(sanitize_for_speech("word*not*"), "word*not*");
}

#[test]
fn tokenizer_golden_vectors() {
    assert_eq!(tokenize(";:.!?,"), vec![1, 2, 4, 5, 6, 3]);
    assert_eq!(
        tokenize("hola, mundo!"),
        vec![50, 57, 54, 43, 3, 16, 55, 63, 56, 46, 57, 5]
    );
    assert_eq!(
        tokenize("ˈola ˌmundo"),
        vec![156, 57, 54, 43, 16, 157, 55, 63, 56, 46, 57]
    );
    // Unknown code points are dropped, matching map(...).filter(...).
    assert_eq!(tokenize("abc😀def"), vec![43, 44, 45, 46, 47, 48]);
    assert_eq!(tokenizer::vocab().len(), 114);
}

#[test]
fn tokenizer_checked_rejects_overlong_input() {
    let long = "a".repeat(MAX_PHONEME_LENGTH + 1);
    let err = tokenize_checked(&long).unwrap_err();
    assert_eq!(
        err.message(),
        "text is too long, must be less than 510 phonemes"
    );
    assert!(tokenize_checked("hola").is_ok());
}

#[test]
fn split_phonemes_keeps_punctuation_with_its_batch() {
    assert_eq!(split_phonemes("hola, mundo!"), ["hola, mundo!"]);
    assert_eq!(split_phonemes("a,b;c.d!e?f"), ["a, b; c. d! e? f"]);
    assert_eq!(split_phonemes("hola;"), ["hola;"]);
    assert!(split_phonemes("   ").is_empty());
}

#[test]
fn split_phonemes_packs_long_input_and_preserves_trailing_punctuation() {
    let batches = split_phonemes(&"a".repeat(600));
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0], "");
    assert_eq!(batches[1], "a".repeat(600));

    let batches = split_phonemes(&format!("{},b", "a".repeat(520)));
    assert_eq!(batches.len(), 3);
    assert_eq!(batches[0], "");
    assert_eq!(batches[1], "a".repeat(520));
    assert_eq!(batches[2], ", b");
}

#[test]
fn wav_writer_header_and_sample_bytes() {
    let samples = [0.0, 1.0, -1.0, 0.5, -0.5, 2.0, -2.0];
    let bytes = pcm_wav_bytes(&samples, 24000).unwrap();
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 36 + 14);
    assert_eq!(&bytes[8..12], b"WAVE");
    assert_eq!(&bytes[12..16], b"fmt ");
    assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 16);
    assert_eq!(u16::from_le_bytes(bytes[20..22].try_into().unwrap()), 1);
    assert_eq!(u16::from_le_bytes(bytes[22..24].try_into().unwrap()), 1);
    assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 24000);
    assert_eq!(u32::from_le_bytes(bytes[28..32].try_into().unwrap()), 48000);
    assert_eq!(u16::from_le_bytes(bytes[32..34].try_into().unwrap()), 2);
    assert_eq!(u16::from_le_bytes(bytes[34..36].try_into().unwrap()), 16);
    assert_eq!(&bytes[36..40], b"data");
    assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 14);

    let expected: Vec<i16> = vec![0, 32767, -32767, 16383, -16383, 32767, -32767];
    for (chunk, sample) in bytes[44..].as_chunks::<2>().0.iter().zip(expected) {
        assert_eq!(i16::from_le_bytes(*chunk), sample);
    }
    assert_eq!(wav_frame_count(&bytes), Some(7));
    assert_eq!(wav_frame_count(&[]), None);
}

#[test]
fn config_defaults_are_voice_on_with_opt_out() {
    let home = Path::new("/home/tester");
    let config = resolve_config(env_from(&[]), home).unwrap();
    assert!(config.enabled);
    assert_eq!(config.model_dir, home.join(".local/share/kokoro"));
    assert_eq!(config.voice, "ef_dora");
    assert_eq!(config.lang, "es");
    assert_eq!(config.max_seconds, 12.0);

    for off in ["0", "false", " FALSE "] {
        let config = resolve_config(env_from(&[("NOVA_VOICE", off)]), home).unwrap();
        assert!(!config.enabled, "NOVA_VOICE={off:?} must disable voice");
    }
    assert!(
        resolve_config(env_from(&[("NOVA_VOICE", "1")]), home)
            .unwrap()
            .enabled
    );
}

#[test]
fn config_env_precedence_and_tilde_expansion() {
    let config = resolve_config(
        env_from(&[
            ("NOVA_KOKORO_DIR", " ~/modelos "),
            ("NOVA_KOKORO_VOICE", " em_alex "),
            ("NOVA_KOKORO_LANG", " es "),
            ("NOVA_VOICE_MAX_SECONDS", "3.5"),
        ]),
        Path::new("/home/tester"),
    )
    .unwrap();
    assert_eq!(config.model_dir, Path::new("/home/tester/modelos"));
    assert_eq!(config.voice, "em_alex");
    assert_eq!(config.lang, "es");
    assert_eq!(config.max_seconds, 3.5);
}

#[test]
fn config_rejects_invalid_max_seconds() {
    let home = Path::new("/home/tester");
    assert_eq!(
        resolve_config(env_from(&[("NOVA_VOICE_MAX_SECONDS", "x")]), home)
            .unwrap_err()
            .message(),
        "invalid NOVA_VOICE_MAX_SECONDS=\"x\" — use seconds, e.g. 12"
    );
    assert!(
        resolve_config(env_from(&[("NOVA_VOICE_MAX_SECONDS", "0")]), home)
            .unwrap_err()
            .message()
            .contains("NOVA_VOICE_MAX_SECONDS must be > 0")
    );
}

#[test]
fn model_presence_error_names_both_files_and_download_url() {
    let root = Path::new("/tmp/kokoro-no-models");
    let missing = missing_models(root, |_| false);
    assert_eq!(missing, ["kokoro-v1.0.onnx", "voices-v1.0.bin"]);
    let err = VoiceError::model_missing(root, &missing)
        .message()
        .to_owned();
    assert!(err.contains("kokoro-v1.0.onnx"), "{err}");
    assert!(err.contains("voices-v1.0.bin"), "{err}");
    assert!(
        err.contains("https://github.com/thewh1teagle/kokoro-onnx/releases"),
        "{err}"
    );
    assert!(err.contains("/tmp/kokoro-no-models"), "{err}");
    assert!(missing_models(root, |_| true).is_empty());
    // The public check over the real filesystem fails with the same message.
    assert!(require_models(root).is_err());
}

#[test]
fn voice_mode_defaults_to_the_parallel_assistant_and_toggles() {
    assert_eq!(VoiceMode::default(), VoiceMode::Assistant);
    assert!(!VoiceMode::Assistant.speaks_session_replies());
    assert!(VoiceMode::Dictate.speaks_session_replies());
    assert_eq!(VoiceMode::Assistant.toggled(), VoiceMode::Dictate);
    assert_eq!(VoiceMode::Dictate.toggled(), VoiceMode::Assistant);
    assert_eq!(
        VoiceMode::Assistant.label_key(),
        "session.voice.mode.assistant"
    );
    assert_eq!(VoiceMode::Dictate.label_key(), "session.voice.mode.dictate");
}

fn assistant(blocks: Vec<crate::transcript::Block>) -> crate::transcript::Item {
    crate::transcript::Item::Assistant {
        blocks,
        streaming: false,
        error: None,
    }
}

#[test]
fn reply_speech_speaks_only_plain_finished_assistant_text() {
    use crate::transcript::Block;

    let spoken = assistant(vec![
        Block::Thinking("internal reasoning".into()),
        Block::Text("Listo: **implementado** y probado.".into()),
    ]);
    assert_eq!(
        plan_reply_speech(VoiceMode::Dictate, true, false, false, &spoken),
        SpeechPlan::Speak("Listo: **implementado** y probado.".to_string())
    );

    let two_blocks = assistant(vec![
        Block::Text("Primera línea.".into()),
        Block::Text("Segunda línea.".into()),
    ]);
    assert_eq!(
        plan_reply_speech(VoiceMode::Dictate, true, false, false, &two_blocks),
        SpeechPlan::Speak("Primera línea.\nSegunda línea.".to_string())
    );
}

#[test]
fn reply_speech_skips_noise_streaming_errors_and_empty_text() {
    use crate::transcript::{Block, Item};

    let streaming = Item::Assistant {
        blocks: vec![Block::Text("aún escribiendo".into())],
        streaming: true,
        error: None,
    };
    let failed = Item::Assistant {
        blocks: vec![Block::Text("parcial".into())],
        streaming: false,
        error: Some("provider error".into()),
    };
    let with_tool = assistant(vec![
        Block::Text("Voy a revisar los archivos.".into()),
        Block::ToolCall,
    ]);
    let thinking_only = assistant(vec![Block::Thinking("solo pienso".into())]);
    let code_only = assistant(vec![Block::Text("```rust\nfn main() {}\n```".into())]);
    let blank = assistant(vec![Block::Text("  \n".into())]);

    for (item, reason) in [
        (streaming, SpeechSkip::Streaming),
        (failed, SpeechSkip::Error),
        (with_tool, SpeechSkip::ToolCall),
        (thinking_only, SpeechSkip::Empty),
        (code_only, SpeechSkip::Empty),
        (blank, SpeechSkip::Empty),
    ] {
        assert_eq!(
            plan_reply_speech(VoiceMode::Dictate, true, false, false, &item),
            SpeechPlan::Skip(reason),
            "{item:?}"
        );
    }

    let tool = Item::Tool {
        call_id: "call-1".into(),
        name: "bash".into(),
        args: serde_json::json!({"command": "cargo test"}),
        status: crate::transcript::ToolStatus::Done,
        output: "ok".into(),
        images: Vec::new(),
        details: serde_json::Value::Null,
        duration_ms: Some(1),
    };
    assert_eq!(
        plan_reply_speech(VoiceMode::Dictate, true, false, false, &tool),
        SpeechPlan::Skip(SpeechSkip::NotAssistant)
    );
    assert_eq!(
        plan_reply_speech(
            VoiceMode::Dictate,
            true,
            false,
            false,
            &Item::User {
                text: "hola".into(),
                images: Vec::new(),
            }
        ),
        SpeechPlan::Skip(SpeechSkip::NotAssistant)
    );
}

#[test]
fn reply_speech_respects_mode_tts_and_recording_interruption() {
    let reply = assistant(vec![crate::transcript::Block::Text("Listo.".into())]);

    // Default/parallel assistant mode keeps its own round's speech path.
    assert_eq!(
        plan_reply_speech(VoiceMode::Assistant, true, false, false, &reply),
        SpeechPlan::Skip(SpeechSkip::ParallelMode)
    );
    // Voice/TTS disabled: silent.
    assert_eq!(
        plan_reply_speech(VoiceMode::Dictate, false, false, false, &reply),
        SpeechPlan::Skip(SpeechSkip::Disabled)
    );
    // Recording interrupts/suppresses speech even for a speakable reply.
    assert_eq!(
        plan_reply_speech(VoiceMode::Dictate, true, true, false, &reply),
        SpeechPlan::Skip(SpeechSkip::Recording)
    );
    // Disabled wins over recording, both before item inspection.
    assert_eq!(
        plan_reply_speech(VoiceMode::Dictate, false, true, false, &reply),
        SpeechPlan::Skip(SpeechSkip::Disabled)
    );
}

#[test]
fn reply_speech_speaks_the_reply_owed_to_a_spoken_prompt_in_assistant_mode() {
    let reply = assistant(vec![crate::transcript::Block::Text("Listo.".into())]);

    // The prompt came from the microphone: the agent's answer is spoken even
    // in Assistant mode (the mode alone still keeps its own round quiet).
    assert_eq!(
        plan_reply_speech(VoiceMode::Assistant, true, false, true, &reply),
        SpeechPlan::Speak("Listo.".into())
    );
    // A typed reply in Assistant mode is still not spoken.
    assert_eq!(
        plan_reply_speech(VoiceMode::Assistant, true, false, false, &reply),
        SpeechPlan::Skip(SpeechSkip::ParallelMode)
    );
}
