#!/usr/bin/env python3
# 供 a3label-a2 的 docker/build.sh 與 a3label-b 的 upgrade-image／rollback-image 呼叫。
import json
import sys

MAX = 4294967295
MISSING = '<missing>'


def value(obj, key):
    return obj.get(key, MISSING) if isinstance(obj, dict) else MISSING


def show(item):
    return json.dumps(item, ensure_ascii=True, separators=(',', ':'))


def validate(info):
    errors = []
    def number(obj, key, minimum, prefix):
        v = value(obj, key)
        if type(v) is not int or not minimum <= v <= MAX:
            errors.append(f'{prefix}{key}: binary={show(v)} expected={minimum}..={MAX}')
            return None
        return v

    protocol = number(info, 'daemon_protocol', 1, '')
    wire = number(info, 'monitor_wire', 1, '')
    contract = value(info, 'schema_contract')
    if not isinstance(contract, dict):
        errors.append(f'schema_contract: binary={show(contract)} expected=object')
        return errors, None
    ranges = value(contract, 'range')
    if not isinstance(ranges, dict):
        errors.append(f'schema_contract.range: binary={show(ranges)} expected=object')
        return errors, None
    nums = {key: number(ranges, key, 0, 'schema_contract.range.') for key in
            ('readable_min', 'readable_max', 'writable_min', 'writable_max')}
    target = number(contract, 'migration_target', 0, 'schema_contract.')
    for kind in ('readable', 'writable'):
        low, high = nums[kind + '_min'], nums[kind + '_max']
        if low is not None and high is not None and low > high:
            errors.append(f'schema_contract.range.{kind}: min={low} max={high}')
    low, high = nums['writable_min'], nums['writable_max']
    if target is not None and low is not None and high is not None and not low <= target <= high:
        errors.append(f'schema_contract.migration_target: binary={target} writable={low}..={high}')
    if errors:
        return errors, None
    labels = {'thala.daemon-protocol': str(protocol), 'thala.monitor-wire': str(wire),
              'thala.schema-range': f'{low}..={high}'}
    return errors, (labels, protocol, wire, target)


def main(args):
    if not args or (args[0] == 'labels' and len(args) != 2) or (args[0] == 'verify' and len(args) not in (3, 4)) or args[0] not in ('labels', 'verify'):
        return ['command: actual=' + show(args) + ' expected=labels|verify']
    try:
        data = [json.loads(arg) for arg in args[1:]]
    except (ValueError, RecursionError) as error:
        return [f'json: actual=invalid expected=JSON ({error})']
    info = data[0] if args[0] == 'labels' else data[1]
    errors, result = validate(info)
    if errors:
        return errors
    labels, protocol, wire, target = result
    if args[0] == 'labels':
        for key, expected in labels.items():
            print(f'{key}={expected}')
        return []
    supplied = data[0]
    for key, expected in labels.items():
        actual = value(supplied, key)
        if actual != expected:
            errors.append(f'{key}: label={show(actual)} binary={expected}')
    if len(data) == 3:
        for key, expected in (('daemon_protocol', protocol), ('monitor_wire', wire), ('schema_version', target)):
            actual = value(data[2], key)
            if type(actual) is not int or actual != expected:
                errors.append(f'{key}: manifest={show(actual)} binary={expected}')
    return errors


if __name__ == '__main__':
    problems = main(sys.argv[1:])
    if problems:
        for problem in problems:
            print(problem, file=sys.stderr)
        sys.exit(3)
