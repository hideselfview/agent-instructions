use super::*;

/// The claim file and the JSON build a note the same way: a state with no
/// note is refused by both, and a known state gives its variant.
#[test]
fn a_state_without_a_note_is_refused_by_the_file_and_the_json() {
    assert_eq!(Note::from_fields(None, None).unwrap(), None);
    assert_eq!(
        Note::from_fields(Some("why".into()), Some("held".into())).unwrap(),
        Some(Note::Held("why".into()))
    );
    assert!(Note::from_fields(None, Some("held".into())).is_err());
    let json = r#"{"who":"a","since":"2026-11-18 10:00","note":null,"note_state":"held"}"#;
    assert!(serde_json::from_str::<Claim>(json).is_err());
}

#[test]
fn the_note_usage_names_each_note_state() {
    let usage = crate::command::Command::Note.usage_text();
    assert!(
        usage.contains(&format!("--state {}]", NOTE_STATES.join("|"))),
        "{usage}"
    );
}

/// The request of `builds note <words>`.
fn request(words: &[&str]) -> Result<NoteRequest> {
    let mut all = vec!["note".to_string()];
    all.extend(words.iter().map(|word| word.to_string()));
    let parsed = crate::command::Command::parse(&all)?;
    let args = crate::args::Args::of(parsed.command, parsed.rest)?;
    let (_, text) = args.positional().split_first().unwrap();
    NoteRequest::read(&args, text)
}

#[test]
fn a_note_command_with_no_text_shows_the_note_and_only_clear_clears_it() {
    assert_eq!(request(&["/w"]).unwrap(), NoteRequest::Show);
    assert_eq!(request(&["/w", "--clear"]).unwrap(), NoteRequest::Clear);
    assert_eq!(
        request(&["/w", "waiting", "on", "CI"]).unwrap(),
        NoteRequest::Set {
            state: None,
            text: "waiting on CI".to_string()
        }
    );
    assert_eq!(
        request(&["/w", "--state", "held", "until", "main"]).unwrap(),
        NoteRequest::Set {
            state: Some("held".to_string()),
            text: "until main".to_string()
        }
    );
    assert!(request(&["/w", "--clear", "text"]).is_err());
    assert!(request(&["/w", "--clear", "--state", "held"]).is_err());
    assert!(request(&["/w", "--state", "held"]).is_err());
}
