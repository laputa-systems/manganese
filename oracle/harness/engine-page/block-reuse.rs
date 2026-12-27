#[cfg(test)]
#[test]
fn one_marker_reuses_discarded_blocks_without_a_decommit_thread() {
    #[repr(C, align(16384))]
    struct Storage([u8; BLOCK_SIZE]);

    assert_eq!(crate::pool::thread_count(), 1);
    assert_eq!(size_of::<Storage>(), BLOCK_SIZE);
    let mut block = Box::new(Storage([0; BLOCK_SIZE]));
    let start = block.0.as_mut_ptr().expose_provenance();
    let pool = Arc::new(BlockPool {
        state: Mutex::new(PoolState::default()),
        reclamation: Mutex::new(()),
    });
    lock(&pool.state).freshly_freed.add(Run { start, blocks: 1 }, false);
    for value in 1..=16 {
        assert_eq!(pool.allocate_block(), start);
        block.0.fill(value);
        assert!(block.0.iter().all(|byte| *byte == value));
        pool.shrink_run(block.0.as_mut_ptr().expose_provenance(), 1, 0, true);
        if DecommitWorker::the_if_started().is_some() {
            pool.return_freed_blocks_to_system();
            panic!("one marker started a decommit thread");
        }
        let state = lock(&pool.state);
        assert!(!state.in_decommit_registry);
        assert!(state.freshly_freed.is_empty());
        assert_eq!(state.blocks.block_count(), 1);
    }
    drop(pool);
}
