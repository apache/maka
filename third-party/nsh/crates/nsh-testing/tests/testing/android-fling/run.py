#!/usr/bin/env python3
"""Run the adjacent App.tsx on an Android emulator with its packaged NSH host.

Install the fixture APK, then run: python3 run.py SERIAL PACKAGE/ACTIVITY
Use a portrait emulator of at least 360dp width; the gestures inject real
MotionEvents and do not exercise the headless scrolling implementation.
"""

import argparse
import json
import re
import subprocess

CASES = ('Grow', 'Shrink', 'Late', 'Horizontal', 'Bounce', 'Anchor')


def check(mode, result):
    edge = result['height'] - result['viewport']
    old_edge = result['initial'] - result['viewport']
    assert result['ends'] == 1 and result['high'] > result['released'] + 30, result
    assert abs(result['position'] - result['beforeEnd']) <= 1, result
    if mode == 'Late':
        assert result['layoutExtent'] > result['initial'] + 100 and not result['measuredChange'], result
        assert abs(result['position'] - old_edge) <= 1, result
        return
    assert result['measuredChange'], result
    if mode == 'Bounce':
        # The bounce-enabled path still follows the release-time boundary.
        assert result['high'] > old_edge + 8 and result['reverse'] > 8, result
        assert abs(result['position'] - old_edge) <= 1, result
        return
    if mode == 'Anchor':
        assert edge > old_edge + 100 and result['anchorOffset'] >= 165 and result['reverse'] <= 1, result
        return
    assert abs(result['position'] - edge) <= 1, result
    if mode in ('Grow', 'Horizontal'):
        assert edge > old_edge + 100 and result['reverse'] <= 1, result
    elif mode == 'Shrink':
        assert edge < old_edge - 100, result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('serial')
    parser.add_argument('component')
    parser.add_argument('--case', action='append', choices=CASES)
    args = parser.parse_args()
    package = args.component.split('/')[0]

    def adb(*command):
        return subprocess.check_output(['adb', '-s', args.serial, *command], text=True)

    assert adb('shell', 'getprop', 'ro.kernel.qemu').strip() == '1', 'use an isolated emulator'
    width, height = map(int, re.findall(r'(\d+)x(\d+)', adb('shell', 'wm', 'size'))[-1])
    # Use the app's accessibility bounds rather than hard-coded toolbar pixel coordinates.
    import xml.etree.ElementTree as ET

    def bounds(prefix):
        adb('shell', 'uiautomator', 'dump', '/sdcard/fling-window.xml')
        document = ET.fromstring(adb('shell', 'cat', '/sdcard/fling-window.xml'))
        node = next(node for node in document.iter('node') if node.get('text', '').startswith(prefix))
        left, top, right, bottom = map(int, re.findall(r'\d+', node.attrib['bounds']))
        return (left + right) // 2, (top + bottom) // 2

    failures = []
    for mode in args.case or CASES:
        adb('shell', 'am', 'force-stop', package)
        adb('shell', 'am', 'start', '-W', '-n', args.component)
        adb('shell', 'input', 'tap', *map(str, bounds(mode)))
        report = bounds(f'Report {mode}:')
        if mode == 'Horizontal':
            swipe = (width * 9 // 10, height // 4, width // 10, height // 4, 65)
        elif mode == 'Anchor':
            swipe = (width // 2, height * 75 // 100, width // 2, height * 36 // 100, 220)
        else:
            swipe = (width // 2, height * 85 // 100, width // 2, height * 27 // 100, 75)
        adb('shell', f'input swipe {" ".join(map(str, swipe))}; sleep 2; input tap {report[0]} {report[1]}; sleep .25')
        pid = adb('shell', 'pidof', package).strip()
        log = adb('logcat', '-d', f'--pid={pid}', '-s', 'nsh')
        results = [json.loads(line.split('FLING_BOUNDS ', 1)[1]) for line in log.splitlines() if 'FLING_BOUNDS ' in line]
        assert len(results) == 1 and results[0]['mode'] == mode, results
        print(json.dumps(results[0]), flush=True)
        try:
            check(mode, results[0])
        except AssertionError:
            failures.append(mode)
    if failures:
        raise SystemExit('Failed: ' + ', '.join(failures))


if __name__ == '__main__':
    main()
