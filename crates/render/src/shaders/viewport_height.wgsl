// Draw-local parameters of the texture set whose maps are bound in group 1
struct ViewportHeight {
    strength: f32,
    y_factor: f32,
    in_normal: f32,
    use_sobel: f32,
};

@group(1) @binding(10) var<uniform> set_height: ViewportHeight;
