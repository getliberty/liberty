//! Table tests for output format selection.

use liberty_image::encode::{FormatPolicy, OutputFormat, SourceFormat, select_format};
use liberty_image::params::TransformParams;

const CHROME: &str = "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8";
const SAFARI_OLD: &str = "image/png,image/svg+xml,image/*;q=0.8,video/*;q=0.8,*/*;q=0.5";
const JPEG: OutputFormat = OutputFormat::Jpeg { progressive: false };
const AVIF_ON: FormatPolicy = FormatPolicy { avif: true };
const AVIF_OFF: FormatPolicy = FormatPolicy { avif: false };

struct Case {
    query: &'static str,
    source: SourceFormat,
    alpha: bool,
    accept: Option<&'static str>,
    policy: FormatPolicy,
    expect: OutputFormat,
    varies: bool,
}

const fn case(query: &'static str, source: SourceFormat, accept: Option<&'static str>) -> Case {
    Case {
        query,
        source,
        alpha: false,
        accept,
        policy: AVIF_OFF,
        expect: JPEG,
        varies: false,
    }
}

#[test]
fn format_selection_table() {
    let cases = [
        case("", SourceFormat::Jpeg, Some(CHROME)),
        Case {
            alpha: true,
            expect: OutputFormat::Png,
            ..case("", SourceFormat::Png, None)
        },
        case("", SourceFormat::Tiff, None),
        Case {
            alpha: true,
            expect: OutputFormat::Png,
            ..case("", SourceFormat::Tiff, None)
        },
        Case {
            expect: OutputFormat::Webp,
            varies: true,
            ..case("auto=format", SourceFormat::Jpeg, Some(CHROME))
        },
        Case {
            policy: AVIF_ON,
            expect: OutputFormat::Avif,
            varies: true,
            ..case("auto=format", SourceFormat::Jpeg, Some(CHROME))
        },
        Case {
            alpha: true,
            policy: AVIF_ON,
            expect: OutputFormat::Png,
            varies: true,
            ..case("auto=format", SourceFormat::Png, Some(SAFARI_OLD))
        },
        Case {
            policy: AVIF_ON,
            varies: true,
            ..case("auto=format", SourceFormat::Jpeg, None)
        },
        Case {
            alpha: true,
            policy: AVIF_ON,
            ..case("auto=format&fm=jpg", SourceFormat::Png, Some(CHROME))
        },
        Case {
            expect: OutputFormat::Jpeg { progressive: true },
            ..case("fm=pjpg", SourceFormat::Png, None)
        },
        Case {
            expect: OutputFormat::Avif,
            ..case("fm=avif", SourceFormat::Png, None)
        },
        Case {
            expect: OutputFormat::Json,
            ..case("fm=json", SourceFormat::Gif, None)
        },
    ];
    for c in cases {
        let params = TransformParams::parse(c.query).unwrap();
        let choice = select_format(&params, c.source, c.alpha, c.accept, c.policy);
        assert_eq!(
            choice.format, c.expect,
            "{} {:?} {:?}",
            c.query, c.source, c.accept
        );
        assert_eq!(
            choice.varies_on_accept, c.varies,
            "{} {:?}",
            c.query, c.accept
        );
    }
}
