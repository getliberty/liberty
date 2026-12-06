//! [`DbOperation`]: the SQL verb of a statement (`db.operation.name`), from
//! a closed list.
//!
//! A statement the store's catalog does not name (`super::statement`) is
//! classified from its own text by keyword only: the first keyword, or for
//! a `WITH` the first verb outside parentheses, quoted text and comments,
//! compared against the closed list. Nothing of the text is kept or
//! exported: the result is a variant, and anything else is
//! [`DbOperation::Other`]. `O(n)` in the statement's length for a `WITH`,
//! `O(first keyword)` otherwise; no allocation.

/// The SQL operation of a statement (`db.operation.name`, DB semconv). A
/// closed list: an operation not on it is [`DbOperation::Other`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DbOperation {
    /// `SELECT` (also `TABLE` and `VALUES`).
    Select = 1,
    /// `INSERT`.
    Insert = 2,
    /// `UPDATE`.
    Update = 3,
    /// `DELETE`.
    Delete = 4,
    /// `MERGE`.
    Merge = 5,
    /// `BEGIN` or `START TRANSACTION`.
    Begin = 6,
    /// `COMMIT`.
    Commit = 7,
    /// `ROLLBACK` (also `ROLLBACK TO SAVEPOINT`).
    Rollback = 8,
    /// `SAVEPOINT`.
    Savepoint = 9,
    /// `RELEASE SAVEPOINT`.
    Release = 10,
    /// `DECLARE` (a cursor).
    Declare = 11,
    /// `FETCH` (from a cursor).
    Fetch = 12,
    /// `CLOSE` (a cursor).
    Close = 13,
    /// `EXPLAIN`.
    Explain = 14,
    /// `SET`.
    Set = 15,
    /// `LOCK`.
    Lock = 16,
    /// `CALL`.
    Call = 17,
    /// Any other statement.
    Other = 18,
}

/// Keyword → operation, the closed list. `TABLE` and `VALUES` read rows.
const KEYWORDS: [(&str, DbOperation); 19] = [
    ("SELECT", DbOperation::Select),
    ("TABLE", DbOperation::Select),
    ("VALUES", DbOperation::Select),
    ("INSERT", DbOperation::Insert),
    ("UPDATE", DbOperation::Update),
    ("DELETE", DbOperation::Delete),
    ("MERGE", DbOperation::Merge),
    ("BEGIN", DbOperation::Begin),
    ("START", DbOperation::Begin),
    ("COMMIT", DbOperation::Commit),
    ("ROLLBACK", DbOperation::Rollback),
    ("SAVEPOINT", DbOperation::Savepoint),
    ("RELEASE", DbOperation::Release),
    ("DECLARE", DbOperation::Declare),
    ("FETCH", DbOperation::Fetch),
    ("CLOSE", DbOperation::Close),
    ("EXPLAIN", DbOperation::Explain),
    ("SET", DbOperation::Set),
    ("LOCK", DbOperation::Lock),
];

/// The verbs a `WITH` query's main statement may start with.
const MAIN_VERBS: [DbOperation; 5] = [
    DbOperation::Select,
    DbOperation::Insert,
    DbOperation::Update,
    DbOperation::Delete,
    DbOperation::Merge,
];

impl DbOperation {
    /// The value of `db.operation.name`; [`DbOperation::Other`] is `_OTHER`
    /// (the semantic conventions' value for an unlisted one).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Select => "SELECT",
            Self::Insert => "INSERT",
            Self::Update => "UPDATE",
            Self::Delete => "DELETE",
            Self::Merge => "MERGE",
            Self::Begin => "BEGIN",
            Self::Commit => "COMMIT",
            Self::Rollback => "ROLLBACK",
            Self::Savepoint => "SAVEPOINT",
            Self::Release => "RELEASE",
            Self::Declare => "DECLARE",
            Self::Fetch => "FETCH",
            Self::Close => "CLOSE",
            Self::Explain => "EXPLAIN",
            Self::Set => "SET",
            Self::Lock => "LOCK",
            Self::Call => "CALL",
            Self::Other => "_OTHER",
        }
    }

    /// Decodes a `#[repr(u8)]` tag stored in an `AtomicU8`; unknown or unset
    /// tags map to [`DbOperation::Other`].
    pub(crate) const fn from_tag(tag: u8) -> Self {
        match tag {
            1 => Self::Select,
            2 => Self::Insert,
            3 => Self::Update,
            4 => Self::Delete,
            5 => Self::Merge,
            6 => Self::Begin,
            7 => Self::Commit,
            8 => Self::Rollback,
            9 => Self::Savepoint,
            10 => Self::Release,
            11 => Self::Declare,
            12 => Self::Fetch,
            13 => Self::Close,
            14 => Self::Explain,
            15 => Self::Set,
            16 => Self::Lock,
            17 => Self::Call,
            _ => Self::Other,
        }
    }

    /// The operation of `sql`, by keyword only (module header).
    pub(crate) fn classify(sql: &str) -> Self {
        let mut words = Words::new(sql);
        match words.next() {
            Some(word) if word.eq_ignore_ascii_case("WITH") => words
                .filter_map(keyword)
                .find(|operation| MAIN_VERBS.contains(operation))
                .unwrap_or(Self::Other),
            Some(word) if word.eq_ignore_ascii_case("CALL") => Self::Call,
            Some(word) => keyword(word).unwrap_or(Self::Other),
            None => Self::Other,
        }
    }
}

/// The listed operation `word` names, if any.
fn keyword(word: &str) -> Option<DbOperation> {
    KEYWORDS
        .iter()
        .find(|(listed, _)| word.eq_ignore_ascii_case(listed))
        .map(|(_, operation)| *operation)
}

/// The bare words of a statement at parenthesis depth zero, skipping
/// quoted strings and identifiers, dollar-quoted bodies and comments.
struct Words<'a> {
    sql: &'a [u8],
    text: &'a str,
    at: usize,
    depth: u32,
}

impl<'a> Words<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            sql: text.as_bytes(),
            text,
            at: 0,
            depth: 0,
        }
    }

    /// Moves past everything from `self.at` up to and including `end`.
    fn skip_past(&mut self, end: &[u8]) {
        let rest = &self.sql[self.at..];
        self.at = rest
            .windows(end.len())
            .position(|window| window == end)
            .map_or(self.sql.len(), |found| self.at + found + end.len());
    }

    /// Skips a `$tag$ … $tag$` body starting at `self.at` (a `$` not
    /// opening a tag, such as a `$1` bind, is skipped alone).
    fn skip_dollar(&mut self) {
        let start = self.at;
        let tag_len = self.sql[start + 1..]
            .iter()
            .position(|byte| !(byte.is_ascii_alphanumeric() || *byte == b'_'));
        match tag_len {
            Some(len) if self.sql[start + 1 + len] == b'$' => {
                let tag = &self.sql[start..start + len + 2];
                self.at = start + tag.len();
                self.skip_past(tag);
            }
            _ => self.at += 1,
        }
    }
}

impl<'a> Iterator for Words<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        while let Some(&byte) = self.sql.get(self.at) {
            let next = self.sql.get(self.at + 1).copied();
            match (byte, next) {
                (b'-', Some(b'-')) => {
                    self.at += 2;
                    self.skip_past(b"\n");
                }
                (b'/', Some(b'*')) => {
                    self.at += 2;
                    self.skip_past(b"*/");
                }
                (b'\'' | b'"', _) => {
                    self.at += 1;
                    self.skip_past(&[byte]);
                }
                (b'$', _) => self.skip_dollar(),
                (b'(', _) => {
                    self.depth += 1;
                    self.at += 1;
                }
                (b')', _) => {
                    self.depth = self.depth.saturating_sub(1);
                    self.at += 1;
                }
                (byte, _) if byte.is_ascii_alphabetic() || byte == b'_' => {
                    let start = self.at;
                    while self
                        .sql
                        .get(self.at)
                        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    {
                        self.at += 1;
                    }
                    if self.depth == 0 {
                        return self.text.get(start..self.at);
                    }
                }
                _ => self.at += 1,
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::DbOperation::{self, *};

    #[test]
    fn statements_are_classified_by_keyword_only() {
        let cases = [
            ("SELECT 1", Select),
            ("  select id FROM documents", Select),
            ("-- note\nINSERT INTO t VALUES (1)", Insert),
            ("/* c */ update t set a = 1", Update),
            ("/*/ DELETE FROM t */ SELECT 1", Select),
            ("/*/*/ SELECT 1", Select),
            ("DELETE FROM t", Delete),
            (
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SET LOCAL x = 1",
                Begin,
            ),
            ("ROLLBACK TO SAVEPOINT liberty_pushdown", Rollback),
            ("DECLARE c NO SCROLL CURSOR FOR SELECT 1", Declare),
            ("FETCH FORWARD 50 FROM c", Fetch),
            ("EXPLAIN (GENERIC_PLAN) SELECT 1", Explain),
            ("WITH a AS (SELECT 1) SELECT * FROM a", Select),
            (
                "WITH a AS (SELECT 1), b AS (DELETE FROM t RETURNING 1) INSERT INTO u SELECT 1",
                Insert,
            ),
            (
                "WITH a AS (SELECT ') update' AS x) UPDATE t SET y = $1",
                Update,
            ),
            ("WITH a AS (SELECT $q$ ) delete $q$) DELETE FROM t", Delete),
            (
                "WITH \"select\" AS (SELECT 1) MERGE INTO t USING a ON true WHEN MATCHED THEN DO NOTHING",
                Merge,
            ),
            ("CALL p()", Call),
            ("VACUUM", Other),
            ("", Other),
            ("WITH a AS (SELECT 1)", Other),
        ];
        for (sql, expected) in cases {
            assert_eq!(DbOperation::classify(sql), expected, "{sql}");
        }
    }

    #[test]
    fn unterminated_quotes_and_tags_end_the_scan() {
        for sql in [
            "WITH a AS (SELECT 'x",
            "WITH $tag$ never",
            "WITH /* open",
            "$",
            "WITH a $",
        ] {
            assert_eq!(DbOperation::classify(sql), Other, "{sql}");
        }
    }
}
