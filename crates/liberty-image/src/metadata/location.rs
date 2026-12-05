//! GPS location of an upload, from its EXIF: Sanity's `geopoint`.
//!
//! Decimal degrees are `degrees + minutes / 60 + seconds / 3600`, negated for
//! `S` and `W`; altitude is metres, negated when `GPSAltitudeRef` is 1 (below
//! sea level). Latitude and longitude are both required.

use exif::{Exif, In, Tag, Value};

/// `{_type: 'geopoint', lat, lng, alt?}` (the JSON shape is built in assets).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoPoint {
    /// Latitude in degrees, -90..=90.
    pub lat: f64,
    /// Longitude in degrees, -180..=180.
    pub lng: f64,
    /// Altitude in metres, when the file records one.
    pub alt: Option<f64>,
}

/// A GPS coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpsAxis {
    /// Latitude (`N`/`S`).
    Latitude,
    /// Longitude (`E`/`W`).
    Longitude,
}

impl std::fmt::Display for GpsAxis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Latitude => "latitude",
            Self::Longitude => "longitude",
        })
    }
}

/// A GPS block that is present but cannot be turned into a [`GeoPoint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GpsError {
    /// A coordinate is not three rationals with non-zero denominators.
    #[error("GPS {axis} is not degrees, minutes and seconds as three rationals")]
    BadCoordinate {
        /// Which coordinate.
        axis: GpsAxis,
    },
    /// A hemisphere reference is not `N`/`S` (latitude) or `E`/`W` (longitude).
    #[error("GPS {axis} reference is not a valid hemisphere letter")]
    BadReference {
        /// Which coordinate.
        axis: GpsAxis,
    },
    /// The position is outside -90..=90 / -180..=180.
    #[error("GPS position is outside the valid latitude and longitude range")]
    OutOfRange,
    /// The altitude is not one rational with a non-zero denominator.
    #[error("GPS altitude is not one rational with a non-zero denominator")]
    BadAltitude,
}

/// The GPS position in `exif`: `Ok(None)` when it records none.
pub(super) fn read(exif: &Exif) -> Result<Option<GeoPoint>, GpsError> {
    let get = |tag| exif.get_field(tag, In::PRIMARY).map(|f| &f.value);
    let (Some(lat), Some(lat_ref), Some(lng), Some(lng_ref)) = (
        get(Tag::GPSLatitude),
        get(Tag::GPSLatitudeRef),
        get(Tag::GPSLongitude),
        get(Tag::GPSLongitudeRef),
    ) else {
        return Ok(None);
    };
    let lat = signed(lat, lat_ref, (b'N', b'S'), GpsAxis::Latitude)?;
    let lng = signed(lng, lng_ref, (b'E', b'W'), GpsAxis::Longitude)?;
    if lat.abs() > 90.0 || lng.abs() > 180.0 {
        return Err(GpsError::OutOfRange);
    }
    let alt = get(Tag::GPSAltitude)
        .map(|value| altitude(value, get(Tag::GPSAltitudeRef)))
        .transpose()?;
    Ok(Some(GeoPoint { lat, lng, alt }))
}

/// Degrees, minutes, seconds with a hemisphere letter → signed decimal degrees.
fn signed(
    dms: &Value,
    reference: &Value,
    (positive, negative): (u8, u8),
    axis: GpsAxis,
) -> Result<f64, GpsError> {
    let Value::Rational(parts) = dms else {
        return Err(GpsError::BadCoordinate { axis });
    };
    let [d, m, s] = parts.as_slice() else {
        return Err(GpsError::BadCoordinate { axis });
    };
    if [d, m, s].iter().any(|r| r.denom == 0) {
        return Err(GpsError::BadCoordinate { axis });
    }
    let degrees = d.to_f64() + m.to_f64() / 60.0 + s.to_f64() / 3600.0;
    let letter = match reference {
        Value::Ascii(strings) => strings.first().and_then(|s| s.first().copied()),
        _ => None,
    };
    match letter.map(|b| b.to_ascii_uppercase()) {
        Some(l) if l == positive => Ok(degrees),
        Some(l) if l == negative => Ok(-degrees),
        _ => Err(GpsError::BadReference { axis }),
    }
}

/// Metres; negative when the reference byte is 1.
fn altitude(value: &Value, reference: Option<&Value>) -> Result<f64, GpsError> {
    let Value::Rational(parts) = value else {
        return Err(GpsError::BadAltitude);
    };
    let [metres] = parts.as_slice() else {
        return Err(GpsError::BadAltitude);
    };
    if metres.denom == 0 {
        return Err(GpsError::BadAltitude);
    }
    let below = matches!(reference, Some(Value::Byte(b)) if b.first() == Some(&1));
    Ok(if below {
        -metres.to_f64()
    } else {
        metres.to_f64()
    })
}
