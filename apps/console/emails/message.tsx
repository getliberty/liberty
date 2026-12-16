import type { ReactNode } from "react";
import { light, styles } from "./theme";

interface MessageProps {
  preview: string;
  title: string;
  children: ReactNode;
  action: string;
  link: string;
  footer: string;
  mark: string;
}

export function Message({ preview, title, children, action, link, footer, mark }: MessageProps) {
  return (
    <html lang="en">
      <head>
        <meta name="viewport" content="width=device-width, initial-scale=1" />
        <meta name="color-scheme" content="light dark" />
        <style>{styles}</style>
      </head>
      <body className="canvas" style={{ margin: 0, backgroundColor: light.background }}>
        <div data-skip-in-text="true" style={{ display: "none", maxHeight: 0, overflow: "hidden" }}>
          {preview}
        </div>
        <table
          role="presentation"
          width="100%"
          cellPadding="0"
          cellSpacing="0"
          className="canvas"
          style={{ backgroundColor: light.background }}
        >
          <tbody>
            <tr>
              <td className="outer" align="center" style={{ padding: "40px 16px" }}>
                <table
                  role="presentation"
                  width="100%"
                  cellPadding="0"
                  cellSpacing="0"
                  style={{ maxWidth: 536 }}
                >
                  <tbody>
                    <tr>
                      <td
                        align="left"
                        className="content"
                        style={{
                          backgroundColor: light.card,
                          color: light.text,
                          fontFamily: "Geist, -apple-system, BlinkMacSystemFont, Arial, sans-serif",
                          fontSize: 16,
                          lineHeight: "24px",
                          padding: 36,
                          border: `1px solid ${light.border}`,
                          borderRadius: 16,
                          overflowWrap: "anywhere",
                        }}
                      >
                        <div
                          style={{
                            fontWeight: 700,
                            fontSize: 23,
                            letterSpacing: "-1.1px",
                            lineHeight: "32px",
                          }}
                        >
                          <img
                            width="30"
                            height="30"
                            alt=""
                            src={mark}
                            style={{ verticalAlign: "middle", marginRight: 9 }}
                          />
                          Liberty
                        </div>
                        <h1
                          style={{
                            fontSize: 28,
                            lineHeight: "34px",
                            letterSpacing: "-1px",
                            margin: "32px 0 12px",
                          }}
                        >
                          {title}
                        </h1>
                        {children}
                        <a
                          className="cta"
                          href={link}
                          style={{
                            display: "inline-block",
                            backgroundColor: light.action,
                            color: light.onAction,
                            fontSize: 15,
                            fontWeight: 600,
                            lineHeight: "22px",
                            padding: "11px 18px",
                            borderRadius: 8,
                            textDecoration: "none",
                            marginTop: 24,
                          }}
                        >
                          {action}
                        </a>
                        <div
                          className="rule secondary"
                          style={{
                            borderTop: `1px solid ${light.border}`,
                            marginTop: 30,
                            paddingTop: 18,
                            fontSize: 13,
                            lineHeight: "20px",
                            color: light.secondary,
                          }}
                        >
                          {footer}
                        </div>
                      </td>
                    </tr>
                  </tbody>
                </table>
              </td>
            </tr>
          </tbody>
        </table>
      </body>
    </html>
  );
}
