"""Two Bumble controllers sharing an in-memory link. No OS Bluetooth adapter."""
import asyncio
import sys
from collections import deque

from bumble import gatt, hci
from bumble.controller import Controller
from bumble.device import Device
from bumble.link import LocalLink


class Sink:
    def __init__(self):
        self.events = deque()

    def on_packet(self, packet):
        if '--stream' in sys.argv:
            print(bytes(packet).hex(), flush=True)
        else:
            self.events.append(bytes(packet))


async def main():
    link = LocalLink()
    sink = Sink()
    central = Controller('central', link=link, public_address='00:00:00:00:00:01')
    # Bumble selects the report format from its feature mask, even when
    # the host issued legacy LE Set Scan Enable rather than extended scan.
    central.le_features &= ~hci.LeFeatureMask.LE_EXTENDED_ADVERTISING
    central.set_packet_sink(sink)
    remote = Controller('remote', link=link, public_address='00:00:00:00:00:02')
    device = Device.with_hci('P4 virtual sensor', hci.Address('C2:12:34:56:AB:CD'), remote, remote)
    battery = gatt.Characteristic(
        '2A19', gatt.Characteristic.Properties.READ | gatt.Characteristic.Properties.NOTIFY,
        gatt.Characteristic.Permissions.READABLE, bytes([73]),
    )
    device.add_service(gatt.Service('180F', [battery]))

    async def discharge():
        for level in (72, 71):
            await asyncio.sleep(0.1)
            battery.value = bytes([level])
            await device.notify_subscribers(battery)

    def subscription(bearer, notify, _indicate):
        if not notify:
            return
        if '--drop' in sys.argv:
            asyncio.get_running_loop().call_later(0.1, lambda: asyncio.create_task(bearer.disconnect()))
        else:
            asyncio.create_task(discharge())

    battery.on(battery.EVENT_SUBSCRIPTION, subscription)
    # Independent switch: drop the second connection and resume advertising
    # after either side disconnects, so one process can serve two scan rounds.
    drop_second = '--drop-second' in sys.argv
    connections = 0

    def connection(link):
        nonlocal connections
        connections += 1
        if drop_second and connections == 2:
            asyncio.get_running_loop().call_later(0.2, lambda: asyncio.create_task(link.disconnect()))

    device.on(device.EVENT_CONNECTION, connection)
    await device.power_on()
    await device.start_advertising(
        advertising_interval_min=40,
        advertising_interval_max=40,
        auto_restart=drop_second,
    )
    print('ready', flush=True)
    while line := await asyncio.to_thread(sys.stdin.readline):
        if line.strip() == '?':
            print(sink.events.popleft().hex() if sink.events else '', flush=True)
        else:
            central.on_packet(bytes.fromhex(line))


if __name__ == '__main__':
    asyncio.run(main())
