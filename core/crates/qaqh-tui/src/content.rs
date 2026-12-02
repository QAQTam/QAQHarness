use qaqh_protocol::ContentRef;

pub fn inline_text(content: &ContentRef) -> String {
    match content {
        ContentRef::Inline { text } => text.clone(),
        ContentRef::Windowed { preview, .. } => preview.clone(),
        ContentRef::Blob { .. } => String::new(),
    }
}