#![forbid(unsafe_code)]

use rune::{AppSpec, Cx, El, col, text};

#[derive(Default)]
struct State;

fn view(_: &State, _: &mut Cx<State>) -> El {
    col().w_full().h_full().center().child(text("autodj"))
}

fn main() {
    rune::run(AppSpec::<State> {
        ..AppSpec::new("autodj", (800.0, 600.0), State::default, view)
    });
}
