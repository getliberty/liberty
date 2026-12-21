//! React Email compiles the layouts before release. At send time only
//! interpolate declared fields, once, without interpreting field contents.

use liberty_api::push_escaped_html;
use liberty_manage::instance::AdminIssued;
use liberty_manage::invites::Issued;
use mail_builder::MessageBuilder;

use crate::metrics_reader::alerts::Alert;

pub(super) enum Notice<'a> {
    Invitation(&'a Issued),
    Administrator(&'a AdminIssued),
    Alert(Alert),
}

#[derive(Debug, thiserror::Error)]
#[error("invalid email template field")]
pub(super) struct InvalidTemplate;

const MARK: &[u8] = include_bytes!("../../../../../../apps/console/brand/icons/favicon-32.png");

struct Layout {
    html: &'static str,
    text: &'static str,
}

macro_rules! layout {
    ($name:literal) => {
        Layout {
            html: include_str!(concat!(
                "../../../../../../apps/console/emails/generated/",
                $name,
                ".html"
            )),
            text: include_str!(concat!(
                "../../../../../../apps/console/emails/generated/",
                $name,
                ".txt"
            )),
        }
    };
}

impl Notice<'_> {
    pub(super) fn build(self, home: &str) -> Result<MessageBuilder<'static>, InvalidTemplate> {
        match self {
            Self::Invitation(issued) => {
                let invite = &issued.invitation;
                layout!("invitation").build(
                    "Liberty project invitation",
                    &[
                        ("project", invite.project.as_str()),
                        ("expires", &invite.expires_at),
                        ("code", issued.code.expose()),
                        ("link", &format!("{home}?invite=1")),
                    ],
                )
            }
            Self::Administrator(issued) => layout!("administrator").build(
                "Liberty instance administrator invitation",
                &[
                    ("expires", &issued.expires_at),
                    ("code", issued.code.expose()),
                    ("link", &format!("{home}?invite=admin")),
                ],
            ),
            Self::Alert(alert) => layout!("alert").build(
                alert.title(),
                &[
                    ("title", alert.title()),
                    ("detail", alert.summary()),
                    ("link", &format!("{home}runtime")),
                ],
            ),
        }
    }
}

impl Layout {
    fn build(
        &self,
        subject: &'static str,
        fields: &[(&str, &str)],
    ) -> Result<MessageBuilder<'static>, InvalidTemplate> {
        Ok(MessageBuilder::new()
            .subject(subject)
            .text_body(render(self.text, fields, String::push_str)?)
            .html_body(render(self.html, fields, push_escaped_html)?)
            .inline("image/png", "mark@liberty", MARK))
    }
}

fn render(
    mut layout: &str,
    fields: &[(&str, &str)],
    append: fn(&mut String, &str),
) -> Result<String, InvalidTemplate> {
    let mut output = String::with_capacity(layout.len());
    while let Some((literal, rest)) = layout.split_once("{{") {
        let (key, tail) = rest.split_once("}}").ok_or(InvalidTemplate)?;
        let (_, value) = fields
            .iter()
            .find(|(name, _)| *name == key)
            .ok_or(InvalidTemplate)?;
        output.push_str(literal);
        append(&mut output, value);
        layout = tail;
    }
    output.push_str(layout);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substitutions_are_escaped_once_and_never_rescanned() {
        let fields = [("title", "<&\"'{{secret}}"), ("secret", "private")];
        assert_eq!(
            render("{{title}}", &fields, push_escaped_html).unwrap(),
            "&lt;&amp;&quot;&#39;{{secret}}"
        );
        assert_eq!(
            render("{{title}}", &fields, String::push_str).unwrap(),
            fields[0].1
        );
        for malformed in ["{{unknown}}", "{{unfinished"] {
            assert!(render(malformed, &fields, push_escaped_html).is_err());
        }
    }
}
