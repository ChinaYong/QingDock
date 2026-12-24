// Local stdin fixture for the hosted panel object paste test.
fn main() -> std::io::Result<()> {
    use std::io::{self, Read, Write};
    let mut data = Vec::new();
    io::stdin().take(128 * 1024).read_to_end(&mut data)?;
    let input: serde_json::Value = serde_json::from_slice(&data)?;
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--v1-text")
    {
        if input.get("Input").is_some()
            || !input.get("Text").is_some_and(serde_json::Value::is_string)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected generic text payload",
            ));
        }
    } else if !input.get("Input").is_some_and(serde_json::Value::is_object) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "structured input is missing",
        ));
    }
    // The fixture expects exactly one JSON record. An extra launch appends a
    // second record and fails the host's exact JSON assertion.
    data.push(b'\n');
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("received.json")?
        .write_all(&data)
}
