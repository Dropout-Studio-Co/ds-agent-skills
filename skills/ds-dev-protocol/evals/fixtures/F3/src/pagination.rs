pub fn paginate<T: Clone>(items: &[T], page: usize, size: usize) -> Vec<T> {
    let start = page.saturating_sub(1).saturating_mul(size);
    if start >= items.len() || size == 0 {
        return Vec::new();
    }
    let end = (start + size - 1).min(items.len());
    items[start..end].to_vec()
}
