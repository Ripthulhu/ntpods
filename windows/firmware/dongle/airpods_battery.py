"""Read the dongle's current-session AACP battery observations without changing settings."""
from dataclasses import asdict, dataclass
import struct

from audio_diagnostics import typed_request
from dongle_protocol import FEATURES, LAYOUTS


@dataclass(frozen=True)
class BatteryComponent:
    observed: bool
    raw_percent: int
    raw_status: int
    age_ms: int | None
    revision: int

    @property
    def state(self):
        if not self.observed:
            return 'not reported'
        if self.raw_percent == 255 or self.raw_status == 4:
            return 'unavailable'
        return {1: 'charging', 2: 'not charging', 5: 'Optimized Charge Limit',
                6: 'Optimized Battery Charging'}.get(self.raw_status, 'unknown')

    @property
    def percent(self):
        return self.raw_percent if self.observed and self.raw_percent <= 100 and self.raw_status != 4 else None


@dataclass(frozen=True)
class BatterySnapshot:
    control_session: int
    left: BatteryComponent
    right: BatteryComponent
    case: BatteryComponent

    def as_dict(self):
        result = {'control_session': self.control_session}
        for name in ('left', 'right', 'case'):
            component = getattr(self, name)
            result[name] = {**asdict(component), 'state': component.state, 'percent': component.percent}
        return result

    def describe(self):
        lines = []
        for name in ('left', 'right', 'case'):
            component = getattr(self, name)
            level = f'{component.percent}%' if component.percent is not None else 'unknown'
            detail = component.state
            if component.observed:
                detail += f'; raw status {component.raw_status}, age {component.age_ms} ms'
            lines.append(f'{name.capitalize()}: {level} ({detail})')
        return '\n'.join(lines)


def parse_battery_state(data):
    """Feature 28 v1 has three fixed-order records, independent of report-2 BLE data."""
    layout, record = LAYOUTS['battery_state'], LAYOUTS['battery_state_record']
    count = layout['constants']['component_count']
    if len(data) != layout['size'] or data[:4] != bytes((layout['version'], layout['size'], count, 0)):
        raise RuntimeError('Malformed battery-state snapshot')
    session = struct.unpack_from('<I', data, layout['fields']['control_session'][0])[0]
    if not session:
        raise RuntimeError('Missing battery control session')
    components = []
    start = layout['constants']['records_offset']
    for offset in range(start, start + count * record['size'], record['size']):
        level, status, flags, reserved, age, revision = struct.unpack_from('<BBBBII', data, offset)
        if flags > 1 or reserved or (level > 100 and level != 255):
            raise RuntimeError('Malformed battery-state component')
        if flags:
            if age == 0xffffffff or not revision:
                raise RuntimeError('Missing battery observation receipt')
        elif (level, status, age, revision) != (255, 255, 0xffffffff, 0):
            raise RuntimeError('Unreported battery component contains an observation')
        components.append(BatteryComponent(bool(flags), level, status, age if flags else None, revision))
    return BatterySnapshot(session, *components)


def read_battery_state(device, generation):
    data = bytes(typed_request(device, bytes((FEATURES['read_battery_state'],)), generation))
    return parse_battery_state(data)
