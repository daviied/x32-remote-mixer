//! Flat planar buffer views.

#[derive(Clone, Copy)]
pub struct AudioBuf<'a> {
    data: &'a [f32],
    channels: usize,
    frames: usize,
}

impl<'a> AudioBuf<'a> {
    pub fn new(data: &'a [f32], channels: usize, frames: usize) -> Self {
        assert_eq!(data.len(), channels * frames);
        Self {
            data,
            channels,
            frames,
        }
    }
    #[inline]
    pub fn channels(&self) -> usize {
        self.channels
    }
    #[inline]
    pub fn frames(&self) -> usize {
        self.frames
    }
    /// All channels, planar.
    #[inline]
    pub fn as_slice(&self) -> &'a [f32] {
        self.data
    }
    #[inline]
    pub fn channel(&self, c: usize) -> &'a [f32] {
        &self.data[c * self.frames..(c + 1) * self.frames]
    }
}

pub struct AudioBufMut<'a> {
    data: &'a mut [f32],
    channels: usize,
    frames: usize,
}

impl<'a> AudioBufMut<'a> {
    pub fn new(data: &'a mut [f32], channels: usize, frames: usize) -> Self {
        assert_eq!(data.len(), channels * frames);
        Self {
            data,
            channels,
            frames,
        }
    }
    #[inline]
    pub fn channels(&self) -> usize {
        self.channels
    }
    #[inline]
    pub fn frames(&self) -> usize {
        self.frames
    }
    #[inline]
    pub fn channel_mut(&mut self, c: usize) -> &mut [f32] {
        let f = self.frames;
        &mut self.data[c * f..(c + 1) * f]
    }
    #[inline]
    pub fn fill(&mut self, v: f32) {
        self.data.fill(v);
    }
}
