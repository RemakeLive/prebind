#![forbid(unsafe_code)]

#[path = "../math.rs"]
mod source;

fn main() -> prebind::Result<()> {
    prebind::serve(source::math::MathService(source::math::MathProvider))
}
