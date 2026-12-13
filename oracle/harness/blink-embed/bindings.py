"""Verify the pinned renderer's mold symbol trace after a Cargo link."""

from pathlib import Path
import sys

WRAPPED = {'getcwd', 'realpath', 'strdup', 'vasprintf'}


def check_private_bindings(trace: Path, engine: Path, names: set[str], wrapper_object: Path | None = None) -> None:
    wrapper_object = wrapper_object or engine.with_name('private-libc.o')
    required = {'malloc', 'calloc', 'realloc', 'free', 'posix_memalign'}
    host_calls: set[str] = set()
    native_calls: set[str] = set()
    providers: set[str] = set()
    transfers: set[str] = set()
    names = names | WRAPPED
    with trace.open() as rows:
        for row in rows:
            if not row.startswith('trace-symbol: '):
                continue
            if ' keeps ' in row and ' for ' in row and ': ' not in row.removeprefix('trace-symbol: '):
                continue
            source, binding = row.removeprefix('trace-symbol: ').rstrip().rsplit(': ', 1)
            action, _, symbol = binding.rpartition(' ')
            private = symbol.startswith('mn_pa_')
            if symbol.removeprefix('mn_pa_') not in names:
                continue
            native = source.startswith(f'{engine}(')
            wrapper = source == str(wrapper_object)
            if action == 'reference to':
                if wrapper and symbol in WRAPPED | {'free', 'mn_pa_malloc'}:
                    transfers.add(symbol)
                    continue
                if private != native:
                    raise ValueError(f'cross-domain allocator reference: {source} -> {symbol}')
                if native:
                    native_calls.add(symbol)
                elif '/host-std.rlib(' in source:
                    host_calls.add(symbol)
            elif action == 'definition of':
                owner = wrapper if symbol.removeprefix('mn_pa_') in WRAPPED else native
                if (owner if private else source.endswith('/libc.so')) and symbol not in providers:
                    providers.add(symbol)
                else:
                    raise ValueError(f'unexpected allocator provider: {source} -> {symbol}')
            else:
                raise ValueError(f'unrecognized allocator trace: {row}')
    if missing := required - host_calls:
        raise ValueError(f'missing Rust std calls: {sorted(missing)}')
    if missing := {'mn_pa_malloc', 'mn_pa_free', 'mn_pa__Znwm', 'mn_pa__ZdlPv'} - native_calls:
        raise ValueError(f'missing engine calls: {sorted(missing)}')
    if transfers != WRAPPED | {'free', 'mn_pa_malloc'}:
        raise ValueError('incomplete libc transfers')
    if missing := {f'mn_pa_{name}' for name in WRAPPED} - native_calls:
        raise ValueError(f'missing engine transfers: {sorted(missing)}')
    if missing := (host_calls | native_calls | transfers | {f'mn_pa_{name}' for name in names}) - providers:
        raise ValueError(f'missing allocator providers: {sorted(missing)}')


def check_link(directory: Path, output: Path, engine: Path) -> None:
    names = {row.split()[0] for row in (directory / 'allocator.symbols').read_text().splitlines()}
    if len(names) != 32:
        raise ValueError('incomplete allocator manifest')
    trace = output / 'trace'
    check_private_bindings(trace, engine, names, output / 'private-libc.o')
    expected = {'_Unwind_RaiseException', '_Unwind_Resume', '_Unwind_DeleteException'}
    with trace.open() as rows:
        for row in rows:
            source, _, symbol = row.rstrip().partition(': definition of ')
            if symbol.startswith('_Unwind_'):
                if not source.endswith('/static-unwind/libgcc_s.a(unwind-dw2.o)') or symbol not in expected:
                    raise ValueError(f'unexpected unwinder definition: {row}')
                expected.remove(symbol)
    if expected:
        raise ValueError(f'missing unwinder definitions: {sorted(expected)}')


if __name__ == '__main__':
    directory = Path(sys.argv[1])
    check_link(directory, Path(sys.argv[2]) if len(sys.argv) > 2 else directory,
               Path(sys.argv[3]) if len(sys.argv) > 3 else directory / 'engine.a')
