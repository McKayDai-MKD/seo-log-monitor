use clap::Parser as ClapParser;

mod aggregate;
mod parser;
mod ua;
mod web;

#[tokio::main]
async fn main() {
    let args = web::Args::parse();
    web::run(args).await;
}
