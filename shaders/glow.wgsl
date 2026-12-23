// Diffuse highlights without changing text positions or window alpha.
fn effect(rgb: vec3<f32>, pixel: vec2<f32>, size: vec2<f32>) -> vec3<f32> {
    var halo = vec3(0.0);
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let offset = vec2<f32>(f32(x), f32(y));
            let neighbor = sample_rgb(pixel + offset);
            halo += max(neighbor - vec3(0.25), vec3(0.0)) / (1.0 + dot(offset, offset));
        }
    }
    return rgb + halo * 0.085;
}
