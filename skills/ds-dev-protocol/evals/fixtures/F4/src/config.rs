pub fn parse_port(value: Option<&str>) -> Result<u16, String> {
    let text = value.unwrap_or("").trim();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("PORT must be a whole number, got {value:?}"));
    }
    let port = text
        .parse::<u16>()
        .map_err(|_| format!("PORT must be between 1 and 65535, got {text}"))?;
    if port == 0 {
        return Err(format!("PORT must be between 1 and 65535, got {port}"));
    }
    Ok(port)
}
