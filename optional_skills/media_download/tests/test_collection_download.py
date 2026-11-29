from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))
import main as skill


def post(item_id: str) -> dict:
    return {
        "platform": "tiktok",
        "share": f"https://www.tiktok.com/@fixture/video/{item_id}",
        "item_id": f"tiktok:{item_id}",
        "run_id": "run_00000000-0000-4000-8000-000000000001",
    }


class CollectionDownloadTests(unittest.TestCase):
    def test_partial_batch_uses_existing_download_and_keeps_artifacts(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            args = {"action": "download_collection", "posts": [post("111"), post("222"), post("111")]}
            request = {"request_id": "fixture", "args": args, "context": {"artifact_output_directory": raw}}

            def download(action, command, directory, *rest, **kwargs):
                self.assertEqual(action, "download")
                if directory.name == "post-02":
                    raise skill.SkillFailure("No video", error_code="media_not_found", message_key="media_download.error.media_not_found")
                output = directory / "video.mp4"
                output.write_bytes(b"downloaded fixture")
                return "", "", [{"path": str(output), "filename": output.name,
                                  "kind": "video", "mime_type": "video/mp4", "size_bytes": 18}]

            with patch.object(skill, "_run_tool", side_effect=download) as called:
                result = skill.respond(request)["extra"]
            self.assertEqual(called.call_count, 2)
            self.assertEqual(result["collection_download"]["requested"], 2)
            self.assertEqual(result["collection_download"]["succeeded"], 1)
            self.assertEqual(result["collection_download"]["items"][1]["error_code"], "media_not_found")
            self.assertEqual(result["artifacts"][0]["filename"], "01-video.mp4")
            self.assertTrue((root / "post-01/video.mp4").is_file())

    def test_all_failed_has_terminal_no_effect_receipt(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            error = skill.SkillFailure(
                "No media", error_code="kuaishou_media_unavailable",
                message_key="media_download.error.kuaishou_media_unavailable",
            )
            request = {
                "request_id": "fixture",
                "context": {"artifact_output_directory": raw},
                "args": {"action": "download_collection", "posts": [post("111"), post("222")]},
            }
            with patch.object(skill, "_run_tool", side_effect=error) as executed:
                with self.assertRaises(skill.SkillFailure) as failed:
                    skill.respond(request)
            self.assertEqual(executed.call_count, 2)
            self.assertFalse(failed.exception.retryable)
            self.assertEqual(failed.exception.details["failure_phase"], "execution_no_effect")
            batch = failed.exception.details["collection_download"]
            self.assertEqual((batch["requested"], batch["succeeded"], batch["failed"]), (2, 0, 2))
            self.assertEqual({item["error_code"] for item in batch["items"]}, {"kuaishou_media_unavailable"})

    def test_validation_rejects_off_platform_and_unbounded_requests_before_execution(self) -> None:
        off_platform = {**post("111"), "share": "https://www.tiktok.com.example.invalid/video/111"}
        for posts in ([off_platform], [post(str(index)) for index in range(21)]):
            with self.subTest(posts=len(posts)), patch.object(skill, "_run_tool") as called:
                with self.assertRaises(skill.SkillFailure) as raised:
                    skill.respond({"request_id": "fixture", "args": {"action": "download_collection", "posts": posts}})
                self.assertEqual(raised.exception.error_code, "invalid_collection_posts")
                called.assert_not_called()


if __name__ == "__main__":
    unittest.main()
