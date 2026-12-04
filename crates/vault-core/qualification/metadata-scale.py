"""Independent small-file and manifest/index working-set qualification."""

import argparse
import json
from pathlib import Path
import tempfile
import time

import psutil


def measure(cli, *args):
    with tempfile.TemporaryFile() as output:
        start = time.perf_counter()
        proc = psutil.Popen([str(cli), *map(str, args)], stdout=output)
        peak = 0
        metric = "sampled_rss_bytes"
        while proc.poll() is None:
            try:
                memory = proc.memory_info()
                peak = max(peak, getattr(memory, "peak_wset", memory.rss))
                if hasattr(memory, "peak_wset"):
                    metric = "peak_working_set_bytes"
            except psutil.NoSuchProcess:
                pass
            time.sleep(0.005)
        elapsed = time.perf_counter() - start
        if proc.returncode:
            raise RuntimeError(f"{args[0]} returned {proc.returncode}")
        output.seek(0)
        return output.read().decode().strip(), {"seconds": elapsed, metric: peak}


def fixture(cli, root, count):
    workspace = root / "work"
    data = workspace / "data"
    repo, out, cache = (root / name for name in ("vault", "restore", "cache"))
    data.mkdir(parents=True)
    out.mkdir()
    cache.mkdir()
    print(json.dumps({"files": count}), flush=True)

    def relative(index):
        return Path(f"{index // 1000:03d}") / f"{index:06d}.bin"

    for index in range(count):
        path = data / relative(index)
        if index % 1000 == 0:
            path.parent.mkdir()
        path.write_bytes(index.to_bytes(8, "little"))

    def run(*args, label=None, report=False):
        result, metrics = measure(cli, *args)
        if label:
            row = {"operation": label, **metrics}
            if report:
                row["index"] = json.loads(result)
            print(json.dumps(row), flush=True)
        return result

    run("init-indexed", repo)
    run("workspace-add", repo, "w", workspace, 1)
    run("project-add", repo, "w", "p", "inherit", "data")
    revision = run("archive", repo, workspace, "p", "data", label="archive")
    manifest = json.loads(run("inspect-revision", repo, revision, label="manifest"))
    assert manifest["files"] == count and manifest["logical_bytes"] == 8 * count
    for cache_state in ("cold", "warm"):
        index = json.loads(run("index-refresh", repo, 1, cache, label=cache_state, report=True))
        assert index["chunks"] == count and index["payload_bytes_read"] == 0
    restored = Path(run("restore", repo, revision, out, label="restore")) / "data"
    for index in range(count):
        assert (restored / relative(index)).read_bytes() == index.to_bytes(8, "little")
    print(json.dumps({"verified_files": count}), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", required=True, type=Path)
    parser.add_argument("--scratch", required=True, type=Path)
    parser.add_argument("--files", type=int, nargs="+", default=[10000, 100000])
    args = parser.parse_args()
    cli = args.cli.resolve(strict=True)
    scratch = args.scratch.resolve(strict=True)
    for count in args.files:
        if count <= 0:
            parser.error("--files requires positive counts")
        with tempfile.TemporaryDirectory(prefix="uv-file-scale-", dir=scratch) as root:
            fixture(cli, Path(root), count)


if __name__ == "__main__":
    main()
