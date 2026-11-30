use mutil_ai::{ChatRequest, Message, ModelAdapter, OpenAI};

#[tokio::main]
async fn main() -> mutil_ai::Result<()> {

    let model = OpenAI::responses("gpt-5.2");

    let request = ChatRequest::new([
        Message::system("你是一个简洁、耐心的 Rust 入门老师。"),
        Message::user("用三句话解释什么是 agent。"),
    ]);

    let response = model.complete(&request).await?;
    println!("{}", response.text());

    Ok(())
}
