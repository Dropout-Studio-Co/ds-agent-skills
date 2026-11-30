pub fn slugify(title: &str) -> String {
    title.trim().to_lowercase().replace(' ', "-")
}
