//! Voice through Amazon Bedrock.
use super::{Provider, Report};
use crate::protocol::Bedrock;
pub fn start(_: &Bedrock, _: Report) -> Result<Box<dyn Provider>, String> { Err("todo".into()) }
