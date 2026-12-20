#![forbid(unsafe_code)]

#[path = "../math.rs"]
mod source;

fn main() -> link::Result<()> {
    link::serve(source::math::MathService(source::math::MathProvider))
}
