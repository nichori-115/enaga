// Runs in its own integration-test process so llama.cpp's ggml is isolated from transcribe.cpp's ggml.
#[test]
fn isolated_llama_backend_loads_and_detects_device() {
    let gpu = enaga_lib::mt_worker::probe_llama_backend()
        .expect("isolated llama.cpp native library should load and initialize");
    assert!(
        !gpu.is_empty(),
        "expected non-empty backend label, got empty"
    );
    println!("Detected llama.cpp backend: {}", gpu);
}
