use wgpu::*;

/// Dispatch the raster compute shader over the given texture.
///
/// Each workgroup covers 16×16 pixels; handles textures smaller than 16px.
pub fn dispatch_raster(
    device: &Device,
    pipeline: &ComputePipeline,
    bind_group_layout: &BindGroupLayout,
    paths_buffer: &Buffer,
    encoder: &mut CommandEncoder,
    output_view: &TextureView,
    size: (u32, u32),
) {
    if size.0 == 0 || size.1 == 0 {
        return;
    }
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: bind_group_layout,
        entries: &[
            BindGroupEntry { binding: 0, resource: paths_buffer.as_entire_binding() },
            BindGroupEntry { binding: 1, resource: BindingResource::TextureView(output_view) },
        ],
    });

    {
        let mut cpass = encoder.begin_compute_pass(&ComputePassDescriptor { label: None, timestamp_writes: None });
        cpass.set_pipeline(pipeline);
        cpass.set_bind_group(0, &bind_group, &[]);
        cpass.dispatch_workgroups(
            size.0.div_ceil(16),
            size.1.div_ceil(16),
            1,
        );
    }
}
