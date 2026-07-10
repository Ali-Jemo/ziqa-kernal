use wgpu::*;

pub struct ComputePipelineConfig {
    pub pipeline: ComputePipeline,
    pub bind_group_layout: BindGroupLayout,
}

pub fn create_pipeline(device: &Device, shader: &ShaderModule) -> ComputePipelineConfig {
    let bind_group_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            BindGroupLayoutEntry { binding: 0, visibility: ShaderStages::COMPUTE, ty: BindingType::Buffer { ty: BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None }, count: None },
            BindGroupLayoutEntry { binding: 1, visibility: ShaderStages::COMPUTE, ty: BindingType::StorageTexture { access: StorageTextureAccess::WriteOnly, format: TextureFormat::R8Unorm, view_dimension: TextureViewDimension::D2 }, count: None },
        ],
    });

    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor { label: None, bind_group_layouts: &[&bind_group_layout], push_constant_ranges: &[] });
    let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None, layout: Some(&pipeline_layout), module: shader, entry_point: Some("main"),
        cache: None,
        compilation_options: Default::default(),
    });

    ComputePipelineConfig { pipeline, bind_group_layout }
}
