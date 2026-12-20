pub fn render(template: &str) -> String {
    template
        .replace("{{headline}}", "A signal through Rust.")
        .replace("{{subtitle}}", crate::logic::subtitle())
}
