// A soft vignette, alternating scanlines and an RGB phosphor mask.
fn effect(rgb: vec3<f32>, pixel: vec2<f32>, size: vec2<f32>) -> vec3<f32> {
    let p = pixel / size * 2.0 - 1.0;
    let vignette = 1.0 - 0.18 * dot(p, p);
    let stripe = select(1.0, 0.78, u32(pixel.y) % 2u == 1u);
    var mask = vec3(0.90);
    mask[u32(pixel.x) % 3u] = 1.15;
    return rgb * mask * stripe * vignette;
}
