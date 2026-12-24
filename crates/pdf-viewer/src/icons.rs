//! Toolbar icons, drawn on a 16-unit grid in the text colour.

use rune::Icon;

macro_rules! icons {
    ($($name:ident = $body:literal;)*) => {
        $(pub static $name: Icon = Icon {
            name: stringify!($name),
            view: 16.0,
            body: concat!(
                r#"<g fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round">"#,
                $body,
                "</g>"
            ),
        };)*
    };
}

icons! {
    SIDEBAR = r#"<rect x="2" y="3" width="12" height="10" rx="1.5"/><path d="M6 3V13"/>"#;
    SEARCH = r#"<circle cx="7" cy="7" r="4"/><path d="M10 10L13.5 13.5"/>"#;
    UP = r#"<path d="M4 10L8 6L12 10"/>"#;
    DOWN = r#"<path d="M4 6L8 10L12 6"/>"#;
    MINUS = r#"<path d="M3.5 8H12.5"/>"#;
    PLUS = r#"<path d="M3.5 8H12.5M8 3.5V12.5"/>"#;
    OPEN = r#"<path d="M2 12.5V4A1 1 0 0 1 3 3H6L7.5 5H12A1 1 0 0 1 13 6V7M2 12.5L4 7H14.5L12.5 12.5Z"/>"#;
    PRINT = r#"<path d="M4.5 6V2.5H11.5V6M4.5 11.5H2.5V6H13.5V11.5H11.5M4.5 9.5H11.5V13.5H4.5Z"/>"#;
    SAVE = r#"<path d="M8 2.5V10M4.5 7L8 10.5L11.5 7M3 13.5H13"/>"#;
    MORE = r#"<path d="M3 4H13M3 8H13M3 12H13"/>"#;
    THUMBNAILS = r#"<rect x="2.5" y="2.5" width="4.5" height="4.5" rx="0.5"/><rect x="9" y="2.5" width="4.5" height="4.5" rx="0.5"/><rect x="2.5" y="9" width="4.5" height="4.5" rx="0.5"/><rect x="9" y="9" width="4.5" height="4.5" rx="0.5"/>"#;
    OUTLINE = r#"<path d="M2.5 4H3M2.5 8H3M2.5 12H3M6 4H13.5M6 8H13.5M6 12H13.5"/>"#;
    ATTACHMENT = r#"<path d="M12.5 7.5L8 12A2.8 2.8 0 0 1 4 8L8.8 3.2A1.9 1.9 0 0 1 11.5 6L6.8 10.6A0.9 0.9 0 0 1 5.5 9.3L9.5 5.3"/>"#;
    LAYERS = r#"<path d="M8 2.5L14 6L8 9.5L2 6ZM2.5 9.5L8 12.8L13.5 9.5"/>"#;
    RIGHT = r#"<path d="M6 4L10 8L6 12"/>"#;
}
