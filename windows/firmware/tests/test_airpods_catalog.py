import contextlib
from dataclasses import replace
import hashlib
import io
import pathlib
import plistlib
import struct
import sys
import unittest
from unittest.mock import patch
import zipfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'dongle'))
import airpods_catalog as catalog
from audio_diagnostics import Unsupported


def asset(build='8B41'):
    return dict(Build=build, DeviceName='A3064', FormatVersion=1, _CompressionAlgorithm='zip',
                _DownloadSize=5000, _MeasurementAlgorithm='SHA-1', _Measurement=b'x' * 20,
                **{'_Measurement-SHA256': b'y' * 32}, __BaseURL='https://updates.cdn-apple.com/2026/test/',
                __RelativePath=catalog.FOLDER + '/' + 'a' * 64 + '.zip')


def plist(*assets):
    return plistlib.dumps(dict(Assets=list(assets), AssetType=catalog.ASSET_TYPE, FormatVersion=1))


def archive(build=(8, 1, 41, 0), model='A3064', image_tag=0x46544142, offset=84):
    output = io.BytesIO()
    with zipfile.ZipFile(output, 'w') as bundle:
        bundle.writestr('Info.plist', plistlib.dumps(dict(CFBundleIdentifier='com.apple.MobileAsset.UARP.' + model)))
        info = dict(CFBundleIdentifier='com.apple.accessory.updater.payload.' + model, FirmwareImageFile='firmware.uarp')
        bundle.writestr('AssetData/Firmware.acsw/Info.plist', plistlib.dumps(info))
        head = struct.pack('>11I', 3, 44, 85, *build, 0, 0, 44, 40)
        row = struct.pack('>2I16x4I', 40, image_tag, 0, 0, offset, 1)
        bundle.writestr('AssetData/Firmware.acsw/firmware.uarp', head + row + b'x' + b'distributor trailer')
    return output.getvalue()


class CatalogTests(unittest.TestCase):
    def test_catalog_binding_covers_each_peer_and_retail_model(self):
        for family in catalog.FAMILIES:
            with self.subTest(family=family.name):
                for model in (*family.buds, family.pair_model):
                    self.assertEqual(family, catalog.family_for_model(model))
                with self.assertRaises(RuntimeError):
                    catalog.family_for_model(family.case)
                raw = archive(model=family.catalog)
                product = plist(asset()).replace(b'A3064', family.catalog.encode())
                selected = replace(catalog.latest_asset(product, family), size=len(raw),
                                   sha256=hashlib.sha256(raw).digest())
                with patch.object(catalog, '_download', side_effect=lambda *a: a[-1].write(raw)):
                    with catalog.verified_firmware(selected) as stream:
                        self.assertEqual(family, stream.family)
                if family != catalog.PRO3:
                    with self.assertRaises(RuntimeError):
                        catalog.latest_asset(product)
        # A2618 is a catalog alias only. A2698 and A2699 are the physical peers.
        with self.assertRaises(RuntimeError):
            catalog.family_for_model('A2618')

    def test_select_latest_numeric_and_allow_identical_duplicate(self):
        latest = catalog.latest_asset(plist(asset('8C2'), asset('10A11'), asset('10A9'), asset('10A11')))
        self.assertEqual('10A11', latest.build)
        self.assertEqual(b'y' * 32, latest.sha256)

    def test_fail_closed_for_ambiguous_malformed_or_unmatched_catalog(self):
        newest = asset()
        good = plist(newest)
        cases = [
            plist(), good.replace(b'UARP.A3064<', b'UARP.A3065<'), plist(dict(newest, DeviceName='A3063')),
            good.replace(b'<key>Build</key>', b'<key>Build</key><string>7A1</string><key>Build</key>'),
            good.replace(catalog.PLIST_DTD.encode(), b'<!DOCTYPE plist [<!ENTITY x "x">]>'),
            b'x' * (catalog.MAX_BYTES + 1), b'<plist/>', plist(dict(newest, Build='8B41a')),
            plist(dict(newest, PrerequisiteBuild='9A20')), plist(dict(newest, _DownloadSize=0)),
            plist(dict(newest, __BaseURL='https://mirror.example/2026/')),
            plist(dict(newest, __RelativePath='../file.zip')), plist(dict(newest, _Measurement=b'x')),
            plist(newest, dict(newest, _DownloadSize=5100)),
        ]
        for item in cases:
            with self.subTest(data=item[:30]), self.assertRaises(RuntimeError):
                catalog.latest_asset(item)

    def test_public_firmware_selection_matches_pro3_reports(self):
        self.assertEqual('9A348', catalog.public_build('', '9442752'))
        self.assertEqual('9B47', catalog.public_build('', '9503472'))
        self.assertIsNone(catalog.public_build('', '09503472'))
        self.assertEqual('9A348', catalog.public_build('9A348', '9437184'))
        self.assertEqual('8B41', catalog.public_build('9A348', ' 8B41 '))
        self.assertEqual('9A348a', catalog.public_build('8B41', '9A348a'))
        self.assertIsNone(catalog.public_build('internal', '9442753'))
        for unknown in (None, '', '9A348a', '9.0.1', '8B999999'):
            with self.assertRaises(ValueError):
                catalog.release_order(unknown)

    def test_verified_bundle_requires_checksum_exact_size_identity_and_matching_image(self):
        def verify(body, *, size=None, digest=None, source=None):
            item = replace(catalog.latest_asset(plist(asset())), size=len(body) if size is None else size,
                           sha256=hashlib.sha256(body).digest() if digest is None else digest)
            def download(host, path, limit, seconds, file):
                self.assertEqual('updates.cdn-apple.com', host)
                self.assertTrue(path.startswith('/2026/test/' + catalog.FOLDER + '/'))
                self.assertEqual(item.size, limit)
                file.write(body)
                return len(body)
            with patch.object(catalog, '_download', side_effect=download):
                catalog.verify_download(item if source is None else replace(item, url=source))
        raw = archive()
        verify(raw)
        for body, kwargs in ((raw, {'size': len(raw) + 1}), (raw, {'digest': b'x' * 32}),
                             (raw, {'source': 'https://other.invalid/file.zip'}), (b'not an archive', {}),
                             (archive(model='A3065'), {}), (archive(build=(8, 1, 42, 0)), {}),
                             (archive(image_tag=0), {}), (archive(offset=0), {}), (archive(offset=83), {})):
            with self.subTest(kwargs=kwargs), self.assertRaises(RuntimeError):
                verify(body, **kwargs)

    def test_network_uses_fixed_url_and_bounded_reads_and_rejects_redirect(self):
        def check(data, status=200):
            stream = io.BytesIO(data)
            with patch.object(catalog.http.client, 'HTTPSConnection') as connect:
                conn = connect.return_value
                response = conn.getresponse.return_value.__enter__.return_value
                response.read1.side_effect = stream.read1
                response.isclosed.return_value = False
                response.status = status
                try:
                    return catalog.fetch_catalog()
                finally:
                    connect.assert_called_once_with('mesu.apple.com', timeout=8)
                    conn.request.assert_called_once_with('GET', '/assets/macos/com_apple_MobileAsset_UARP_A3064/'
                                                         'com_apple_MobileAsset_UARP_A3064.xml',
                                                         headers={'Accept-Encoding': 'identity'})
                    conn.close.assert_called_once()
        self.assertEqual(b'abc', check(b'abc'))
        with self.assertRaisesRegex(RuntimeError, 'length'):
            check(b'x' * (catalog.MAX_BYTES + 1))
        with self.assertRaisesRegex(RuntimeError, '302'):
            check(b'other', 302)
        with patch.object(catalog.time, 'monotonic', side_effect=(0, 21)), self.assertRaises(TimeoutError):
            check(b'late')


if __name__ == '__main__':
    unittest.main()
