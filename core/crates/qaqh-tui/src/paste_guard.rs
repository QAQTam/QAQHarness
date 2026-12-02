pub const MAX_PASTE_BYTES: usize = 64 * 1024;

pub fn sanitize(input: &str) -> (String, bool) {
    let mut out = String::with_capacity(input.len().min(MAX_PASTE_BYTES));
    let mut truncated = false;
    let mut previous_cr = false;
    for ch in input.chars() {
        if out.len() >= MAX_PASTE_BYTES {
            truncated = true;
            break;
        }
        match ch {
            '\r' => {
                out.push('\n');
                previous_cr = true;
                continue;
            }
            '\n' => {
                if previous_cr {
                    previous_cr = false;
                    continue;
                }
                out.push('\n');
            }
            '\t' => out.push('\t'),
            other if other.is_control() => {}
            other => out.push(other),
        }
        previous_cr = false;
    }
    (out, truncated)
}