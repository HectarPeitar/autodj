#![forbid(unsafe_code)]

mod app;
mod brain;
mod fixtures;
mod model;
mod theme;
mod view;

fn main() {
    app::build().run();
}
