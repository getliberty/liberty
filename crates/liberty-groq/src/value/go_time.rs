//! Datetimes as Go prints a UTC `time.Time`: the text legacy GROQ (`0.1`)
//! returns for datetime arithmetic.

use std::fmt;

use super::DateTime;

impl DateTime {
    /// The instant as Go prints a UTC time (`2006-01-02 15:04:05.12 +0000
    /// UTC`: the fraction without trailing zeros, omitted when zero).
    pub(crate) fn go_string(self) -> String {
        GoTime(self).to_string()
    }
}

/// [`DateTime::go_string`].
struct GoTime(DateTime);

impl fmt::Display for GoTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.write_civil(f, ' ', |f, millis| {
            let mut fraction = millis;
            let mut digits = 3;
            while fraction % 10 == 0 {
                fraction /= 10;
                digits -= 1;
            }
            write!(f, ".{fraction:0digits$}")
        })?;
        f.write_str(" +0000 UTC")
    }
}

#[cfg(test)]
mod tests {
    use super::DateTime;

    fn parse(text: &str) -> DateTime {
        DateTime::parse(text).unwrap_or_else(|| panic!("{text} should parse"))
    }

    #[test]
    fn go_strings_trim_the_fraction() {
        assert_eq!(
            parse("2006-01-02T15:04:09Z").go_string(),
            "2006-01-02 15:04:09 +0000 UTC"
        );
        assert_eq!(
            parse("2006-01-02T15:04:09.120Z").go_string(),
            "2006-01-02 15:04:09.12 +0000 UTC"
        );
        assert_eq!(
            parse("2006-01-02T15:04:09.007Z").go_string(),
            "2006-01-02 15:04:09.007 +0000 UTC"
        );
    }
}
