# =============================================================================
# File: tests/s3/g1/exact_deselect.py - pytest plugin: deselects the test ids
#       listed in the files of $S3_G1_EXACT_DESELECT (separated by `:`)
#       exactly. `--deselect` matches node id prefixes, so
#       `test_object_lock_put_obj_lock` would also drop every
#       `test_object_lock_put_obj_lock_*` test.
# =============================================================================
import os


def pytest_collection_modifyitems(config, items):
    path = os.environ.get("S3_G1_EXACT_DESELECT")
    if not path:
        return
    ids = set()
    for one in path.split(os.pathsep):
        with open(one) as f:
            ids |= {line.strip() for line in f if line.startswith("s3tests/")}
    keep = [i for i in items if i.nodeid not in ids]
    drop = [i for i in items if i.nodeid in ids]
    if drop:
        config.hook.pytest_deselected(items=drop)
        items[:] = keep
