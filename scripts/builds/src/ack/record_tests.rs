use super::*;

fn tokens(tokens: &[&str]) -> Vec<String> {
    tokens.iter().map(|token| token.to_string()).collect()
}

fn sections() -> Vec<(String, String)> {
    vec![
        ("builds help".to_string(), "aa".to_string()),
        ("builds help lists".to_string(), "bb".to_string()),
    ]
}

#[test]
fn a_reading_keeps_each_parts_tokens_until_the_next_reading_replaces_them() {
    let db = crate::db::memory();
    start_reading(&db, "s1", "agent", "v1", 10, &tokens(&["t0", "t1", "t2"])).unwrap();
    assert_eq!(
        reading(&db, "s1", "agent").unwrap(),
        Some(Reading {
            version: "v1".to_string(),
            tokens: tokens(&["t0", "t1", "t2"]),
        })
    );
    start_reading(&db, "s1", "agent", "v2", 11, &tokens(&["u0", "u1"])).unwrap();
    let replaced = reading(&db, "s1", "agent").unwrap().unwrap();
    assert_eq!(replaced.tokens, tokens(&["u0", "u1"]));
    assert_eq!(reading(&db, "s1", "other").unwrap(), None);
}

#[test]
fn an_acknowledgement_replaces_the_last_one_keeps_its_version_drops_the_old_one_and_ends_the_reading()
 {
    let db = crate::db::memory();
    acknowledge(&db, "s1", "agent", "v1", &[]).unwrap();
    start_reading(&db, "s1", "agent", "v2", 10, &tokens(&["k0", "k1"])).unwrap();
    acknowledge(&db, "s1", "agent", "v2", &sections()).unwrap();
    assert_eq!(last(&db, "s1", "agent").unwrap(), Some("v2".to_string()));
    assert_eq!(kept_sections(&db, "v2").unwrap(), Some(sections()));
    assert_eq!(kept_sections(&db, "v1").unwrap(), None);
    assert_eq!(kept_sections(&db, "v3").unwrap(), None);
    assert_eq!(reading(&db, "s1", "agent").unwrap(), None);
}

#[test]
fn builds_keeps_each_version_an_agents_acknowledgement_names_and_no_other() {
    let db = crate::db::memory();
    acknowledge(&db, "s1", "agent", "old", &sections()).unwrap();
    acknowledge(&db, "s1", "other", "v1", &sections()).unwrap();
    acknowledge(&db, "s1", "other", "v2", &sections()).unwrap();
    assert!(kept_sections(&db, "old").unwrap().is_some());
    assert!(kept_sections(&db, "v2").unwrap().is_some());
    assert_eq!(kept_sections(&db, "v1").unwrap(), None);
    let gone: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM ack_version_section WHERE version = 'v1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(gone, 0);
}

#[test]
fn a_token_is_not_empty() {
    let db = crate::db::memory();
    assert!(start_reading(&db, "s1", "agent", "v1", 8, &tokens(&[""])).is_err());
}

/// Deletes every kept version, which no write of this file's does: the state
/// that a store from before builds kept every version an acknowledgement
/// names starts from.
pub fn forget_every_version(db: &Connection) {
    db.execute("DELETE FROM ack_version", []).unwrap();
}
