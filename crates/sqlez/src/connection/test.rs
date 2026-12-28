use anyhow::Result;
use indoc::indoc;
use std::{
    fs,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::connection::Connection;

static NEXT_NAMED_MEMORY_DB_ID: AtomicUsize = AtomicUsize::new(0);

fn unique_named_memory_db(prefix: &str) -> String {
    format!(
        "{prefix}_{}_{}",
        std::process::id(),
        NEXT_NAMED_MEMORY_DB_ID.fetch_add(1, Ordering::Relaxed)
    )
}

fn literal_named_memory_paths(name: &str) -> [String; 3] {
    let main = format!("file:{name}?mode=memory&cache=shared");
    [main.clone(), format!("{main}-wal"), format!("{main}-shm")]
}

struct NamedMemoryPathGuard {
    paths: [String; 3],
}

fn remove_test_file(path: &str) {
    if let Err(error) = fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("Failed to clean up named database test path: {error}");
    }
}

impl NamedMemoryPathGuard {
    fn new(name: &str) -> Self {
        let paths = literal_named_memory_paths(name);
        for path in &paths {
            remove_test_file(path);
        }
        Self { paths }
    }
}

impl Drop for NamedMemoryPathGuard {
    fn drop(&mut self) {
        for path in &self.paths {
            remove_test_file(path);
        }
    }
}

#[test]
fn string_round_trips() -> Result<()> {
    let connection = Connection::open_memory(Some("string_round_trips"));
    connection.exec(indoc! {"
        CREATE TABLE text (
            text TEXT
        );"})?()?;

    let text = "Some test text";

    connection.exec_bound("INSERT INTO text (text) VALUES (?);")?(text)?;

    assert_eq!(
        connection.select_row("SELECT text FROM text;")?()?,
        Some(text.to_string())
    );

    Ok(())
}

#[test]
fn tuple_round_trips() -> Result<()> {
    let connection = Connection::open_memory(Some("tuple_round_trips"));
    connection.exec(indoc! {"
            CREATE TABLE test (
                text TEXT,
                integer INTEGER,
                blob BLOB
            );"})?()?;

    let first_tuple = ("test".to_string(), 64, vec![0, 1, 2, 4, 8, 16, 32, 64]);
    let second_tuple = ("test2".to_string(), 32, vec![64, 32, 16, 8, 4, 2, 1, 0]);

    let mut insert = connection.exec_bound::<(String, usize, Vec<u8>)>(
        "INSERT INTO test (text, integer, blob) VALUES (?, ?, ?)",
    )?;

    insert(first_tuple.clone())?;
    insert(second_tuple.clone())?;

    assert_eq!(
        connection.select::<(String, usize, Vec<u8>)>("SELECT * FROM test")?()?,
        vec![first_tuple, second_tuple]
    );
    Ok(())
}

#[test]
fn bool_round_trips() -> Result<()> {
    let connection = Connection::open_memory(Some("bool_round_trips"));
    connection.exec(indoc! {"
            CREATE TABLE bools (
                t INTEGER,
                f INTEGER
            );"})?()?;

    connection.exec_bound("INSERT INTO bools(t, f) VALUES (?, ?)")?((true, false))?;

    assert_eq!(
        connection.select_row::<(bool, bool)>("SELECT * FROM bools;")?()?,
        Some((true, false))
    );
    Ok(())
}

#[test]
fn backup_rejects_an_invalid_destination() {
    let connection = Connection::open_memory(None);
    assert!(connection.backup_main(&connection).is_err());
}

#[test]
fn backup_propagates_a_full_destination() -> Result<()> {
    let source = Connection::open_memory(None);
    let destination = Connection::open_memory(None);
    source.exec("CREATE TABLE payload (data BLOB)")?()?;
    source.exec("INSERT INTO payload VALUES (zeroblob(65536))")?()?;
    destination.exec("PRAGMA max_page_count = 1")?()?;
    let error = source
        .backup_main(&destination)
        .expect_err("insufficient page capacity");
    assert!(error.to_string().contains("full"), "{error:#}");
    destination.exec("PRAGMA max_page_count = 1000")?()?;
    source.backup_main(&destination)?;
    assert_eq!(
        destination.select_row::<i64>("SELECT length(data) FROM payload")?()?,
        Some(65536)
    );
    Ok(())
}

#[test]
fn backup_propagates_a_locked_source() -> Result<()> {
    let source = Connection::open_memory(None);
    let destination = Connection::open_memory(None);
    source.exec("BEGIN IMMEDIATE")?()?;
    source.exec("CREATE TABLE pending (id INTEGER)")?()?;
    let error = source
        .backup_main(&destination)
        .expect_err("source has a write transaction");
    assert!(error.to_string().contains("locked"), "{error:#}");
    source.exec("COMMIT")?()?;
    source.backup_main(&destination)?;
    assert_eq!(
        destination.select_row::<i64>("SELECT count(*) FROM pending")?()?,
        Some(0)
    );
    Ok(())
}

#[test]
fn backup_works() -> Result<()> {
    let first_connection = Connection::open_memory(Some("backup_works"));
    first_connection.exec(indoc! {"
            CREATE TABLE blobs (
                data BLOB
            );"})?()?;
    let blob = vec![0, 1, 2, 4, 8, 16, 32, 64];
    first_connection.exec_bound::<Vec<u8>>("INSERT INTO blobs (data) VALUES (?);")?(blob.clone())?;

    let second_connection = Connection::open_memory(Some("backup_works_other"));
    first_connection.backup_main(&second_connection)?;

    let read_blobs = second_connection.select::<Vec<u8>>("SELECT * FROM blobs;")?()?;
    assert_eq!(read_blobs, vec![blob]);
    Ok(())
}

#[test]
fn named_memory_connections_do_not_create_literal_backing_files() -> Result<()> {
    let name = unique_named_memory_db("named_memory_connections_do_not_create_backing_files");
    let guard = NamedMemoryPathGuard::new(&name);

    let first_connection = Connection::open_memory(Some(&name));
    first_connection.exec(indoc! {"
            CREATE TABLE shared (
                value INTEGER
            )"})?()?;
    first_connection.exec("INSERT INTO shared (value) VALUES (7)")?()?;

    let second_connection = Connection::open_memory(Some(&name));
    assert_eq!(
        second_connection.select_row::<i64>("SELECT value FROM shared")?()?,
        Some(7)
    );

    for path in &guard.paths {
        assert!(
            fs::metadata(path).is_err(),
            "named in-memory database unexpectedly created backing file {path}"
        );
    }
    Ok(())
}

#[test]
fn multi_step_statement_works() -> Result<()> {
    let connection = Connection::open_memory(Some("multi_step_statement_works"));

    connection.exec(indoc! {"
            CREATE TABLE test (
                col INTEGER
            )"})?()?;

    connection.exec(indoc! {"
    INSERT INTO test(col) VALUES (2)"})?()?;

    assert_eq!(
        connection.select_row::<usize>("SELECT * FROM test")?()?,
        Some(2)
    );
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
#[test]
fn test_sql_has_syntax_errors() {
    let connection = Connection::open_memory(Some("test_sql_has_syntax_errors"));
    let first_stmt = "CREATE TABLE kv_store(key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT ;";
    let second_stmt = "SELECT FROM";

    let second_offset = connection
        .sql_has_syntax_error(second_stmt)
        .expect("invalid statement")
        .1;

    let res = connection
        .sql_has_syntax_error(&format!("{}\n{}", first_stmt, second_stmt))
        .map(|(_, offset)| offset);

    assert_eq!(res, Some(first_stmt.len() + second_offset + 1));
}

#[test]
fn test_alter_table_syntax() {
    let connection = Connection::open_memory(Some("test_alter_table_syntax"));

    assert!(
        connection
            .sql_has_syntax_error("ALTER TABLE test ADD x TEXT")
            .is_none()
    );

    assert!(
        connection
            .sql_has_syntax_error("ALTER TABLE test AAD x TEXT")
            .is_some()
    );
}
