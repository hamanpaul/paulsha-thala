use thala_domain::projection::{MonitorCursor, MonitorError};
use thala_store::{connection::open_in_memory, facts::events_after, write::insert_notification};

#[test]
fn cursor_boundaries_cover_retained_and_deleted_notifications() {
    let db = open_in_memory().unwrap();
    assert_eq!(
        events_after(&db, MonitorCursor(1), 0).unwrap_err(),
        MonitorError::CursorExpired {
            oldest: MonitorCursor(1)
        }
    );
    assert_eq!(
        events_after(&db, MonitorCursor(0), 10).unwrap(),
        (vec![], MonitorCursor(0))
    );
    for _ in 0..3 {
        insert_notification(&db, None, "next_step_changed").unwrap();
    }
    assert_eq!(
        events_after(&db, MonitorCursor(4), 0).unwrap_err(),
        MonitorError::CursorExpired {
            oldest: MonitorCursor(1)
        }
    );
    assert_eq!(
        events_after(&db, MonitorCursor(3), 10).unwrap(),
        (vec![], MonitorCursor(3))
    );
    db.execute("DELETE FROM notifications WHERE notification_seq = 1", [])
        .unwrap();
    assert_eq!(
        events_after(&db, MonitorCursor(0), 10).unwrap_err(),
        MonitorError::CursorExpired {
            oldest: MonitorCursor(2)
        }
    );
    let (events, next) = events_after(&db, MonitorCursor(1), 10).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(next, MonitorCursor(3));
    db.execute("DELETE FROM notifications", []).unwrap();
    assert_eq!(
        events_after(&db, MonitorCursor(4), 10).unwrap_err(),
        MonitorError::CursorExpired {
            oldest: MonitorCursor(4)
        }
    );
    assert_eq!(
        events_after(&db, MonitorCursor(3), 10).unwrap(),
        (vec![], MonitorCursor(3))
    );
    assert_eq!(
        events_after(&db, MonitorCursor(2), 10).unwrap_err(),
        MonitorError::CursorExpired {
            oldest: MonitorCursor(4)
        }
    );
}

#[test]
fn restored_backup_rejects_cursor_from_later_database() {
    let db = open_in_memory().unwrap();
    for _ in 0..5 {
        insert_notification(&db, None, "next_step_changed").unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let backup = dir.path().join("backup.sqlite");
    db.execute("VACUUM INTO ?1", [backup.to_str().unwrap()])
        .unwrap();
    for _ in 0..5 {
        insert_notification(&db, None, "next_step_changed").unwrap();
    }
    let restored = rusqlite::Connection::open(backup).unwrap();
    assert_eq!(
        events_after(&restored, MonitorCursor(10), 10).unwrap_err(),
        MonitorError::CursorExpired {
            oldest: MonitorCursor(1)
        }
    );
}

#[test]
fn bounded_page_stops_before_later_damage_and_rechecks_cursor() {
    use thala_store::facts::events_after_while;
    let db = open_in_memory().unwrap();
    for _ in 0..3 {
        insert_notification(&db, None, "next_step_changed").unwrap();
    }
    db.execute(
        "UPDATE notifications SET kind='bad-event' WHERE notification_seq=3",
        [],
    )
    .unwrap();
    let (events, next) = events_after_while(&db, MonitorCursor(0), 3, |event| {
        Ok(event.cursor == MonitorCursor(1))
    })
    .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(next, MonitorCursor(1));
    assert_eq!(
        events_after_while(&db, next, 3, |_| Ok(true)).unwrap_err(),
        MonitorError::Malformed
    );
    db.execute(
        "UPDATE sqlite_sequence SET seq=1 WHERE name='notifications'",
        [],
    )
    .unwrap();
    assert_eq!(
        events_after_while(&db, next, 1, |_| Ok(true)).unwrap().1,
        MonitorCursor(2)
    );
    assert_eq!(
        events_after_while(&db, next, 2, |_| Ok(true)).unwrap_err(),
        MonitorError::CursorExpired {
            oldest: MonitorCursor(1)
        }
    );
    assert_eq!(
        events_after_while(&db, MonitorCursor(2), 0, |_| unreachable!()).unwrap_err(),
        MonitorError::CursorExpired {
            oldest: MonitorCursor(1)
        }
    );
}
