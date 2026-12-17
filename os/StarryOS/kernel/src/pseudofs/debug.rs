use alloc::sync::Arc;

use super::{DirMaker, DirMapping, SimpleDir, SimpleFs};

const DEBUGFS_MAGIC: u32 = 0x64626720;

/// Create a new debugfs filesystem.
pub fn new_debugfs() -> axfs_ng_vfs::Filesystem {
    // TODO: update fs_type
    SimpleFs::new_with("debug".into(), DEBUGFS_MAGIC, debugfs_builder)
}

fn debugfs_builder(fs: Arc<SimpleFs>) -> DirMaker {
    #[allow(unused_mut)]
    let mut root = DirMapping::new();
    #[cfg(feature = "tracepoint")]
    {
        let tracing = crate::tracepoint::init_tracing_dir(fs.clone());
        root.add("tracing", tracing);
    }
    #[cfg(not(feature = "tracepoint"))]
    let _ = fs;
    SimpleDir::new_maker(fs, Arc::new(root))
}
