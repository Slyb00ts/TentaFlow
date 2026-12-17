(module
    (memory (export "memory") 1 16)
    (func (export "tentaflow_client_alloc") (param i32) (result i32) local.get 0)
    (func (export "tentaflow_client_free") (param i32 i32))
    (func (export "tentaflow_client_init") (param i32 i32) (result i32) i32.const 0)
    (func (export "tentaflow_client_wake") (param i32 i32) (result i32)
        i32.const 0 i32.const 1 local.get 0 memory.fill
        loop $again local.get 1 br_if $again end i32.const 7)
)
