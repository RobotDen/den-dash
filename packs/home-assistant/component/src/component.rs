//! The WebAssembly export: Den Dash's component host calls `render` with one JSON object per event.

wit_bindgen::generate!({
    world: "integration",
    path: "wit",
});

struct Component;

impl Guest for Component {
    fn render(input: String) -> String {
        crate::handle(&input)
    }
}

export!(Component);
