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
}
