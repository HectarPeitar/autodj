//! Monochrome SVG icons for the shell.
//!
//! Geometry follows openDJ's icon set (GPL-2.0-or-later), with `currentColor` so each
//! `rune::icon` takes its colour from the surrounding element.

use rune::Icon;

pub static SETTINGS: Icon = Icon::svg(
    "settings",
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-0.7671 -0.7671 17.5342 17.5342"><path d="M 8 5.5 A 2.5 2.5 0 1 1 7.99 5.5 Z M 8 1.5 L 8 3.5 M 8 12.5 L 8 14.5 M 1.5 8 L 3.5 8 M 12.5 8 L 14.5 8 M 3.4 3.4 L 4.8 4.8 M 11.2 11.2 L 12.6 12.6 M 3.4 12.6 L 4.8 11.2 M 11.2 4.8 L 12.6 3.4 M 8 3.5 A 4.5 4.5 0 1 1 7.99 3.5 Z" fill="none" stroke="currentColor" stroke-width="1.5342"/></svg>"#,
);

pub static CLOSE: Icon = Icon::svg(
    "close",
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M 3.5 3.5 L 12.5 12.5 M 12.5 3.5 L 3.5 12.5" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/></svg>"#,
);

pub static PENCIL: Icon = Icon::svg(
    "pencil",
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-0.8889 -0.8889 17.7778 17.7778"><path d="M 10.5 2.5 L 13.5 5.5 L 5.5 13.5 L 2 14 L 2.5 10.5 Z M 9 4 L 12 7" fill="none" stroke="currentColor" stroke-width="1.7778" stroke-linejoin="round"/></svg>"#,
);

pub static FOLDER: Icon = Icon::svg(
    "folder",
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 14"><path d="M 1 2.5 Q 1 1 2.5 1 L 6 1 L 7.5 2.5 L 13.5 2.5 Q 15 2.5 15 4 L 15 11.5 Q 15 13 13.5 13 L 2.5 13 Q 1 13 1 11.5 Z" fill="currentColor"/></svg>"#,
);

pub static LIBRARY: Icon = Icon::svg(
    "library",
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1.1429 -1.1429 18.2857 18.2857"><path d="M 3 3 L 3 13 M 6 3 L 6 13 M 9 3 L 9 13 M 12 3 L 14 13" fill="none" stroke="currentColor" stroke-width="2.2857" stroke-linecap="round" stroke-linejoin="round"/></svg>"#,
);

pub static ALBUM: Icon = Icon::svg(
    "album",
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-0.8182 -0.8182 19.6364 19.6364"><path d="M 9 2 A 7 7 0 1 1 8.99 2 Z M 9 7.5 A 1.5 1.5 0 1 1 8.99 7.5 Z" fill="none" stroke="currentColor" stroke-width="1.6364"/></svg>"#,
);

pub static QUEUE: Icon = Icon::svg(
    "queue",
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M 1.5 3.5 H 10 M 1.5 8 H 10 M 1.5 12.5 H 7" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><path d="M 11 10 L 15 12.5 L 11 15 Z" fill="currentColor"/></svg>"#,
);

pub static PLAY: Icon = Icon::svg(
    "play",
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M 3 2 L 14 8 L 3 14 Z" fill="currentColor"/></svg>"#,
);

pub static PAUSE: Icon = Icon::svg(
    "pause",
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M 3.5 2.5 H 6.5 V 13.5 H 3.5 Z M 9.5 2.5 H 12.5 V 13.5 H 9.5 Z" fill="currentColor"/></svg>"#,
);

pub static STOP: Icon = Icon::svg(
    "stop",
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M 3.5 3.5 H 12.5 V 12.5 H 3.5 Z" fill="currentColor"/></svg>"#,
);

pub static NEXT: Icon = Icon::svg(
    "next",
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 18 18"><path d="M 14 3 L 16 3 L 16 15 L 14 15 Z M 3 3 L 12 9 L 3 15 Z" fill="currentColor"/></svg>"#,
);

pub static ALERT: Icon = Icon::svg(
    "alert",
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M 8 2 L 14.5 13.5 H 1.5 Z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M 8 6.2 V 9.8 M 8 11.4 V 11.6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/></svg>"#,
);

pub static MARK: Icon = Icon::svg(
    "autodj",
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="56 56 144 144"><path d="M72 186 L128 70 L184 186" fill="none" stroke="currentColor" stroke-width="25" stroke-linecap="round" stroke-linejoin="round"/><path d="M96 154 H112 L122 132 L134 172 L145 154 H160" fill="none" stroke="currentColor" stroke-opacity="0.62" stroke-width="13" stroke-linecap="round" stroke-linejoin="round"/></svg>"#,
);
