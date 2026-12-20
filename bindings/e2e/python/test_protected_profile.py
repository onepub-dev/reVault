"""Exercise independent Profile access against a temporary native Vault."""
import tempfile
import unittest
from pathlib import Path

from revault_api import ProfileOperation, RevaultError, SecretString, Vault


class ProtectedProfileTest(unittest.TestCase):
    def test_reopen(self):
        with tempfile.TemporaryDirectory() as root, SecretString("independent profile credential") as phrase:
            path = Path(root) / "archive.lbox"
            with Vault.open_or_create(root, b"temporary vault credential") as vault:
                closed = SecretString("discarded profile credential")
                closed.close()
                with self.assertRaisesRegex(RevaultError, "credential is closed"):
                    vault.unlock_profile("work", closed, operation=ProfileOperation.CREATE_KEY_PAIR)
                with vault.unlock_profile("work", phrase, operation=ProfileOperation.CREATE_KEY_PAIR) as profile:
                    with profile.create_lockbox(path) as writer:
                        writer.set_variable("STATUS", "persisted")
                        writer.commit()
                with self.assertRaises(RevaultError):
                    profile.open_lockbox(path)
            with Vault.open(root, b"temporary vault credential") as vault:
                with vault.unlock_profile("work", phrase) as profile:
                    with profile.open_lockbox(path) as reader:
                        self.assertEqual(reader.get_variable("STATUS"), "persisted")
                        with self.assertRaises(RevaultError):
                            reader.commit()
