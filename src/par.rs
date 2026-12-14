//! Parallel iterators when built with the `cli` feature (rayon); plain sequential iterators otherwise
//! (the browser build is single threaded). Same method names, so call sites do not change.
#[cfg(feature = "cli")]
pub use rayon::prelude::*;

#[cfg(not(feature = "cli"))]
pub use seq::*;
#[cfg(not(feature = "cli"))]
mod seq {
    pub trait IntoParIter: IntoIterator + Sized {
        fn into_par_iter(self) -> Self::IntoIter {
            self.into_iter()
        }
    }
    impl<T: IntoIterator> IntoParIter for T {}
    pub trait ParSlice<T> {
        fn par_iter_mut(&mut self) -> std::slice::IterMut<'_, T>;
        fn par_chunks_mut(&mut self, n: usize) -> std::slice::ChunksMut<'_, T>;
    }
    impl<T> ParSlice<T> for [T] {
        fn par_iter_mut(&mut self) -> std::slice::IterMut<'_, T> {
            self.iter_mut()
        }
        fn par_chunks_mut(&mut self, n: usize) -> std::slice::ChunksMut<'_, T> {
            self.chunks_mut(n)
        }
    }
}
