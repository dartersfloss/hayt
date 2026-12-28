//! Log classification for mesh shaders whose standalone outputs exceed
//! Metal's 32 KiB limit. When mesh-pixel linking is enabled and triggers for
//! the shader's output size, pipeline creation will attempt linking the
//! standalone translation with the pixel shader; whether that fits is only
//! known once linking has run (`translate_linked` warns if it does not).

use hayt_shader::emit::METAL_MESH_OUTPUT_BYTES;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Alone {
    /// Standalone outputs fit within Metal's limit.
    Fits,
    /// Standalone outputs exceed the limit; pipeline creation will attempt
    /// linking with the pixel shader (the outcome is checked once linking runs).
    Linked,
    /// Standalone outputs exceed the limit and will not be linked down.
    Dropped,
}

pub(super) fn alone(bytes: u32, link_over: Option<u32>) -> Alone {
    if bytes <= METAL_MESH_OUTPUT_BYTES {
        Alone::Fits
    } else if link_over.is_some_and(|over| bytes > over) {
        Alone::Linked
    } else {
        Alone::Dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_standalone_mesh_outputs() {
        let over = METAL_MESH_OUTPUT_BYTES + 1;
        assert_eq!(alone(METAL_MESH_OUTPUT_BYTES, None), Alone::Fits);
        assert_eq!(alone(METAL_MESH_OUTPUT_BYTES, Some(0)), Alone::Fits);
        assert_eq!(alone(over, None), Alone::Dropped);
        assert_eq!(alone(over, Some(METAL_MESH_OUTPUT_BYTES)), Alone::Linked);
        assert_eq!(alone(over, Some(over)), Alone::Dropped);
    }
}
