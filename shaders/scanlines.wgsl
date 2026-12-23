// RGB is straight (unpremultiplied). Coordinates are physical pixels.
fn effect(rgb: vec3<f32>, pixel: vec2<f32>, size: vec2<f32>) -> vec3<f32> {
    return rgb * select(1.0, 0.78, u32(pixel.y) % 2u == 1u);
}
