use std::io;

fn main() -> io::Result<()> {
    use std::fs::File;
    use std::io::Write;
    use std::path::PathBuf;

    use prebind_util::{fs, path};

    let file_path = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected a file path"))?;
    let file = File::open(&file_path)?;
    let mut buffer = [0; 80];
    let count = fs::read_at(&file, &mut buffer, 0)?;
    let mut output = io::stdout().lock();
    if let Some(name) = path::basename(&file_path) {
        writeln!(output, "First {count} bytes of {}", name.to_string_lossy())?;
    }
    output.write_all(&buffer[..count])
}
