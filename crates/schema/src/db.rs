/// Tables of `history.db`, shared by the daemon and the app; the `store` crate has those of the readings.
/// The longest key of an event that the app is asked about.
pub const ASKED_KEY_MAX: usize = 200;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS series (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS snapshots (
    module TEXT NOT NULL, t INTEGER NOT NULL, data TEXT NOT NULL,
    PRIMARY KEY (module, t)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS errors (
    t INTEGER NOT NULL, module TEXT NOT NULL, message TEXT NOT NULL,
    PRIMARY KEY (t, module)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS meta (t INTEGER PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS procs (
    id INTEGER PRIMARY KEY, pid INTEGER NOT NULL, start_time INTEGER NOT NULL, comm TEXT NOT NULL,
    cmdline TEXT, user TEXT, first_t INTEGER NOT NULL, last_t INTEGER NOT NULL,
    UNIQUE (pid, start_time));
CREATE TABLE IF NOT EXISTS cgroups (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS events (
    t INTEGER NOT NULL, kind TEXT NOT NULL, key TEXT NOT NULL, boot_id TEXT, summary TEXT NOT NULL,
    data TEXT NOT NULL,
    PRIMARY KEY (t, kind, key)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS events_state (name TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS programs (
    id INTEGER PRIMARY KEY, exe TEXT NOT NULL, comm TEXT NOT NULL, UNIQUE (exe, comm));
CREATE TABLE IF NOT EXISTS units (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS execs (
    t_us INTEGER NOT NULL, pid INTEGER NOT NULL, ppid INTEGER NOT NULL, uid INTEGER NOT NULL,
    program_id INTEGER NOT NULL, parent_id INTEGER NOT NULL, unit_id INTEGER NOT NULL, cmdline TEXT,
    t_end_us INTEGER, status INTEGER,
    PRIMARY KEY (t_us, pid)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS exec_hourly (
    t INTEGER NOT NULL, uid INTEGER NOT NULL, program_id INTEGER NOT NULL, parent_id INTEGER NOT NULL,
    unit_id INTEGER NOT NULL, count INTEGER NOT NULL, failed INTEGER NOT NULL, first_us INTEGER NOT NULL,
    last_us INTEGER NOT NULL,
    PRIMARY KEY (t, uid, program_id, parent_id, unit_id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS conn_1m (
    t INTEGER NOT NULL, owner_id INTEGER NOT NULL, dir TEXT NOT NULL, proto TEXT NOT NULL,
    remote BLOB NOT NULL, port INTEGER NOT NULL, count INTEGER NOT NULL, failed INTEGER NOT NULL,
    rx INTEGER NOT NULL, tx INTEGER NOT NULL, retransmits INTEGER NOT NULL, rtt_min_us INTEGER,
    PRIMARY KEY (t, owner_id, dir, proto, remote, port)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS conn_hourly (
    t INTEGER NOT NULL, owner_id INTEGER NOT NULL, dir TEXT NOT NULL, proto TEXT NOT NULL,
    remote BLOB NOT NULL, port INTEGER NOT NULL, count INTEGER NOT NULL, failed INTEGER NOT NULL,
    rx INTEGER NOT NULL, tx INTEGER NOT NULL, retransmits INTEGER NOT NULL, rtt_min_us INTEGER,
    PRIMARY KEY (t, owner_id, dir, proto, remote, port)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS conn_owners (
    id INTEGER PRIMARY KEY, uid INTEGER NOT NULL, unit_id INTEGER NOT NULL, program_id INTEGER NOT NULL,
    UNIQUE (uid, unit_id, program_id));
CREATE INDEX IF NOT EXISTS procs_last ON procs (last_t);
";

/// Readings as single rows, as written before they were packed. Only a history not converted yet has these.
pub const PLAIN: &str = "
CREATE TABLE IF NOT EXISTS points (
    series_id INTEGER NOT NULL, t INTEGER NOT NULL, value REAL NOT NULL,
    PRIMARY KEY (series_id, t)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS rollup_1m (
    series_id INTEGER NOT NULL, t INTEGER NOT NULL,
    min REAL NOT NULL, avg REAL NOT NULL, max REAL NOT NULL, count INTEGER NOT NULL,
    PRIMARY KEY (series_id, t)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS rollup_15m (
    series_id INTEGER NOT NULL, t INTEGER NOT NULL,
    min REAL NOT NULL, avg REAL NOT NULL, max REAL NOT NULL, count INTEGER NOT NULL,
    PRIMARY KEY (series_id, t)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS proc_points (
    proc_id INTEGER NOT NULL, t INTEGER NOT NULL, cpu_pct REAL, rss_bytes INTEGER, threads INTEGER,
    fds INTEGER, read_bps REAL, write_bps REAL,
    PRIMARY KEY (proc_id, t)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS proc_rollup_1m (
    proc_id INTEGER NOT NULL, t INTEGER NOT NULL, cpu_avg REAL, cpu_max REAL, rss_avg REAL, rss_max INTEGER,
    threads_max INTEGER, fds_max INTEGER, read_bps_avg REAL, write_bps_avg REAL, count INTEGER NOT NULL,
    PRIMARY KEY (proc_id, t)) WITHOUT ROWID;
";

/// Columns added to `SCHEMA`'s tables since their first release, as (table, column, type). A new database gets them
/// the way an existing one does, by `ALTER TABLE` after `SCHEMA`, so the two always have the same shape.
pub const ADDED_COLUMNS: &[(&str, &str, &str)] = &[("procs", "ppid", "INTEGER"), ("procs", "cgroup_id", "INTEGER")];

/// Run after `ADDED_COLUMNS`, which it needs.
pub const AFTER_ADDED: &str = "CREATE INDEX IF NOT EXISTS procs_cgroup ON procs (cgroup_id);";

pub const CONNECTIONS_STORED: &str = "
SELECT coalesce(sum(pgsize), 0) FROM dbstat WHERE aggregate = TRUE
AND name IN ('conn_1m', 'conn_hourly', 'conn_owners')";
