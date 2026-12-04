//! RFC 3339 parser for [`DateTime`].

/// The validated fields of an RFC 3339 timestamp.
pub(super) struct Fields {
    pub(super) year: i64,
    pub(super) month: i64,
    pub(super) day: i64,
    pub(super) hour: i64,
    pub(super) minute: i64,
    pub(super) second: i64,
    pub(super) millis: i64,
    pub(super) offset_minutes: i64,
}

impl Fields {
    pub(super) fn parse(bytes: &[u8]) -> Option<Self> {
        let mut cursor = Cursor { bytes, pos: 0 };
        let year = cursor.digits(4)?;
        cursor.eat(b'-')?;
        let month = cursor.digits(2)?;
        cursor.eat(b'-')?;
        let day = cursor.digits(2)?;
        cursor.eat(b'T')?;
        let hour = cursor.digits(2)?;
        cursor.eat(b':')?;
        let minute = cursor.digits(2)?;
        cursor.eat(b':')?;
        let second = cursor.digits(2)?;
        let millis = cursor.fraction()?;
        let offset_minutes = cursor.offset()?;
        let valid = cursor.pos == bytes.len()
            && (1..=12).contains(&month)
            && (1..=days_in_month(year, month)).contains(&day)
            && hour < 24
            && minute < 60
            && second < 60;
        valid.then_some(Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
            millis,
            offset_minutes,
        })
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn eat(&mut self, byte: u8) -> Option<()> {
        (self.peek() == Some(byte)).then(|| self.pos += 1)
    }

    fn digit(&mut self) -> Option<i64> {
        let byte = self.peek().filter(u8::is_ascii_digit)?;
        self.pos += 1;
        Some(i64::from(byte - b'0'))
    }

    fn digits(&mut self, count: usize) -> Option<i64> {
        (0..count).try_fold(0, |acc, _| Some(acc * 10 + self.digit()?))
    }

    /// An optional `.` followed by one or more digits, as milliseconds.
    fn fraction(&mut self) -> Option<i64> {
        if self.peek() != Some(b'.') {
            return Some(0);
        }
        self.pos += 1;
        let mut millis = 0;
        let mut count = 0;
        while let Some(digit) = self.digit() {
            if count < 3 {
                millis = millis * 10 + digit;
            }
            count += 1;
        }
        let scale = match count {
            0 => return None,
            1 => 100,
            2 => 10,
            _ => 1,
        };
        Some(millis * scale)
    }

    /// `Z` or `±HH:MM`, as minutes east of UTC.
    fn offset(&mut self) -> Option<i64> {
        let sign = match self.peek()? {
            b'Z' => {
                self.pos += 1;
                return Some(0);
            }
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        self.pos += 1;
        let hours = self.digits(2)?;
        self.eat(b':')?;
        let minutes = self.digits(2)?;
        (hours < 24 && minutes < 60).then_some(sign * (hours * 60 + minutes))
    }
}

fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}
