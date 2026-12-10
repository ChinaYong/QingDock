// Local stdin fixture for the hosted panel object paste test.
fn main() -> std::io::Result<()> {
    use std::io::{self, Read};
    let mut data = Vec::new();
    io::stdin().take(128 * 1024).read_to_end(&mut data)?;
    let input: serde_json::Value = serde_json::from_slice(&data)?;
    if !input.get("Input").is_some_and(serde_json::Value::is_object) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "structured input is missing"));
    }
    std::fs::write("received.json", data)
}
