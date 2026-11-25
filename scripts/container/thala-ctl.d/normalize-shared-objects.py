"""Restore the managed repository's shared-object modes before a container is replaced.

The daemon refuses to start unless every regular file under `<repo_dir>/.git/objects` is 0444 and
every directory is 0755. An earlier `m5 gc-readback` ran `git gc` as root and restored only the
owner, leaving pack and info files at 0440/0640. `upgrade-image` and `rollback-image` feed this
script to `python3 -I -` inside the still-running container as the Core user, before they stop it.

The repository path comes from the daemon configuration named by THALA_CONFIG; a configuration that
cannot be read, or has no absolute `repo_dir`, is a failure (the caller must not stop the container).
Symlinks are neither followed nor changed; the check and the chmod are separate steps, which is
acceptable because only the Core user can write below the shared objects. Exit status 0 prints
`normalized=<count>`. The caller copies this file into the container and verifies its checksum
before running it, so a shortened copy cannot pass as a successful run.
"""
import json
import os
import stat
import sys

FILE_MODE = 0o444
DIRECTORY_MODE = 0o755


def repository_objects():
    try:
        with open(os.environ['THALA_CONFIG'], encoding='utf-8') as source:
            repo = json.load(source).get('repo_dir')
    except (KeyError, OSError, ValueError, AttributeError) as error:
        raise SystemExit(f'cannot read the daemon configuration: {type(error).__name__}')
    if not isinstance(repo, str) or not os.path.isabs(repo):
        raise SystemExit('daemon configuration has no absolute repo_dir')
    return os.path.join(repo, '.git', 'objects')


def normalize(objects):
    """Return (changed, failures); `failures` lists every path that could not be read or corrected.

    A directory that cannot be listed is a failure too: skipping its subtree would report success
    while objects below it still have the wrong mode.
    """
    changed, failures = 0, []

    def visit(path):
        nonlocal changed
        try:
            mode = os.lstat(path).st_mode
            if stat.S_ISDIR(mode):
                expected = DIRECTORY_MODE
            elif stat.S_ISREG(mode):
                expected = FILE_MODE
            else:
                return  # symlinks and special files are left for the daemon's own check to report
            if stat.S_IMODE(mode) != expected:
                os.chmod(path, expected)
                changed += 1
            if stat.S_ISDIR(mode):
                with os.scandir(path) as entries:
                    names = sorted(entry.name for entry in entries)
        except FileNotFoundError:
            return  # removed while scanning; nothing left to correct
        except OSError:
            failures.append(path)
            return
        if stat.S_ISDIR(mode):
            for name in names:
                visit(os.path.join(path, name))

    visit(objects)
    return changed, failures


def main():
    objects = repository_objects()
    try:
        top = os.lstat(objects)
    except FileNotFoundError:
        print('normalized=0 objects=absent')  # a repository that has not been seeded yet
        return 0
    if not stat.S_ISDIR(top.st_mode):
        raise SystemExit('the shared objects path is not a directory')
    changed, failures = normalize(objects)
    if failures:
        raise SystemExit(f'cannot read or correct {len(failures)} shared object(s), first: {failures[0]} '
                         '(not owned by the Core user?)')
    print(f'normalized={changed}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
