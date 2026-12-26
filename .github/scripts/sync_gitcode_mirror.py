#!/usr/bin/env python3
"""Mirror GitHub Releases and static update feeds to AtomGit / GitCode.

Design constraints:
- Uses only Python standard library (zero pip installs).
- Idempotent: safe to re-run or backfill any release tag; skips matching assets.
- Avoids relying on raw.gitcode.com for `.json` (which returns 403) by storing
  `releases.<channel>.json` as attachments on fixed `feed-<channel>` releases,
  served anonymously via `https://gitcode.com/<owner>/<repo>/releases/download/...`.
- Retention pruning keeps recent releases and never deletes any version still
  referenced by the active `releases.<channel>.json` feeds.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import hashlib
import json
import os
import re
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

GITHUB_API = "https://api.github.com"
GITCODE_API = "https://api.gitcode.com/api/v5"
CHANNELS = ("win-x64-stable", "win-x64-nightly", "android-arm64-stable", "android-arm64-nightly")
USER_AGENT = "mono-gitcode-mirror-sync/1.0"
PRUNABLE_SUFFIXES = (".nupkg", ".exe", ".zip", ".tar.gz", ".apk")
# Upload a few release assets concurrently: a single GitHub-runner connection to
# GitCode is heavily throttled, while parallel streams finish a full release in
# a fraction of the time. All assets are mirrored so GitCode release pages expose
# the same Setup/Portable/updater/changelog/checksum files as GitHub.
UPLOAD_WORKERS = max(1, int(os.environ.get("MIRROR_UPLOAD_WORKERS", "4")))


def log(msg: str) -> None:
    print(f"[mirror] {msg}", flush=True)


def http_request(
    method: str,
    url: str,
    *,
    headers: dict[str, str] | None = None,
    data: bytes | Any = None,
    timeout: int = 60,
    max_attempts: int = 4,
    allow_statuses: set[int] | None = None,
) -> tuple[int, bytes, Any]:
    req_headers = {"User-Agent": USER_AGENT}
    if headers:
        req_headers.update(headers)

    for attempt in range(1, max_attempts + 1):
        req = urllib.request.Request(url, data=data, headers=req_headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                return resp.status, resp.read(), resp.headers
        except urllib.error.HTTPError as err:
            body = err.read()
            if allow_statuses and err.code in allow_statuses:
                return err.code, body, err.headers
            retryable = err.code in (408, 429, 500, 502, 503, 504)
            if retryable and attempt < max_attempts:
                retry_after = err.headers.get("Retry-After")
                wait = float(retry_after) if retry_after and retry_after.isdigit() else 2.0 ** attempt
                wait = min(wait, 30.0)
                log(f"HTTP {err.code} on {method} {sanitize_url(url)}; retrying in {wait:.1f}s ({attempt}/{max_attempts})")
                time.sleep(wait)
                continue
            snippet = body.decode("utf-8", errors="replace")[:500]
            raise RuntimeError(f"HTTP {err.code} for {method} {sanitize_url(url)}: {snippet}") from err
        except (urllib.error.URLError, TimeoutError, OSError) as err:
            if attempt < max_attempts:
                wait = min(2.0 ** attempt, 30.0)
                log(f"Network error on {method} {sanitize_url(url)}: {err}; retrying in {wait:.1f}s ({attempt}/{max_attempts})")
                time.sleep(wait)
                continue
            raise RuntimeError(f"Network error for {method} {sanitize_url(url)}: {err}") from err
    raise AssertionError("unreachable")


def sanitize_url(url: str) -> str:
    parsed = urllib.parse.urlsplit(url)
    if not parsed.query:
        return url
    params = urllib.parse.parse_qsl(parsed.query, keep_blank_values=True)
    redacted = [(k, "***" if k.lower() in ("access_token", "token", "auth_key", "signature") else v) for k, v in params]
    return urllib.parse.urlunsplit((parsed.scheme, parsed.netloc, parsed.path, urllib.parse.urlencode(redacted), ""))


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest().lower()


def parse_checksums(text: str) -> dict[str, str]:
    sums: dict[str, str] = {}
    for line in text.splitlines():
        parts = line.strip().split(None, 1)
        if len(parts) == 2 and re.fullmatch(r"[0-9a-fA-F]{64}", parts[0]):
            sums[parts[1].lstrip("*").strip()] = parts[0].lower()
    return sums


def is_nightly_release(release: dict[str, Any]) -> bool:
    tag = str(release.get("tag_name") or "")
    return bool(release.get("prerelease")) or "-nightly." in tag or "-beta." in tag or "-rc." in tag or "-alpha." in tag


def tag_to_version(tag: str) -> str:
    return tag[1:] if tag.startswith("v") else tag


def protected_versions_from_feeds(feeds: dict[str, bytes]) -> set[str]:
    versions: set[str] = set()
    for channel, raw in feeds.items():
        try:
            data = json.loads(raw.decode("utf-8"))
        except Exception as err:
            log(f"Warning: failed to parse feed {channel}: {err}")
            continue
        for asset in data.get("Assets") or []:
            ver = asset.get("Version")
            if isinstance(ver, str) and ver:
                versions.add(ver)
    return versions


class GitHubClient:
    def __init__(self, repo: str, token: str | None) -> None:
        self.repo = repo
        self.token = token or ""

    def _headers(self, accept: str = "application/vnd.github+json") -> dict[str, str]:
        h = {"Accept": accept}
        if self.token:
            h["Authorization"] = f"Bearer {self.token}"
        return h

    def list_releases(self, per_page: int = 100) -> list[dict[str, Any]]:
        results: list[dict[str, Any]] = []
        page = 1
        while True:
            url = f"{GITHUB_API}/repos/{self.repo}/releases?per_page={per_page}&page={page}"
            _, body, _ = http_request("GET", url, headers=self._headers())
            data = json.loads(body.decode("utf-8"))
            if not data:
                break
            results.extend(r for r in data if not r.get("draft"))
            if len(data) < per_page:
                break
            page += 1
        return results

    def get_release_by_tag(self, tag: str) -> dict[str, Any]:
        enc = urllib.parse.quote(tag, safe="")
        url = f"{GITHUB_API}/repos/{self.repo}/releases/tags/{enc}"
        _, body, _ = http_request("GET", url, headers=self._headers())
        return json.loads(body.decode("utf-8"))

    def download_asset(self, asset: dict[str, Any], dest: Path) -> None:
        url = asset["browser_download_url"]
        req_headers = {"User-Agent": USER_AGENT}
        if self.token:
            # Avoid sending GitHub token to redirected CDN hosts handled by urllib,
            # use the API asset endpoint with octet-stream only if needed; public repos
            # work directly on browser_download_url.
            pass
        for attempt in range(1, 5):
            req = urllib.request.Request(url, headers=req_headers, method="GET")
            try:
                with urllib.request.urlopen(req, timeout=120) as resp, dest.open("wb") as out:
                    while True:
                        chunk = resp.read(1024 * 1024)
                        if not chunk:
                            break
                        out.write(chunk)
                return
            except Exception as err:
                if attempt == 4:
                    raise RuntimeError(f"Failed downloading {asset['name']}: {err}") from err
                wait = min(2.0 ** attempt, 20.0)
                log(f"Download retry for {asset['name']} in {wait:.1f}s: {err}")
                time.sleep(wait)

    def fetch_static_feed(self, channel: str) -> bytes | None:
        file_name = f"releases.{channel}.json"
        branch = f"updates-{channel}"
        urls = [
            f"https://raw.githubusercontent.com/{self.repo}/{branch}/{file_name}",
        ]
        if channel.endswith("-stable"):
            urls.insert(0, f"https://github.com/{self.repo}/releases/latest/download/{file_name}")
        for url in urls:
            try:
                status, body, _ = http_request("GET", url, allow_statuses={404})
                if status == 200:
                    json.loads(body.decode("utf-8"))
                    return body
            except Exception as err:
                log(f"Feed fetch warning ({url}): {err}")
        return None


class GitCodeClient:
    def __init__(self, repo: str, token: str) -> None:
        self.owner, self.name = repo.split("/", 1)
        self.owner_enc = urllib.parse.quote(self.owner, safe="")
        self.name_enc = urllib.parse.quote(self.name, safe="")
        self.token = token
        self.last_call = 0.0
        self._pace_lock = threading.Lock()

    def _pace(self) -> None:
        # Gentle pacing to avoid GitCode API rate limits (429).
        with self._pace_lock:
            elapsed = time.monotonic() - self.last_call
            if elapsed < 0.6:
                time.sleep(0.6 - elapsed)
            self.last_call = time.monotonic()

    def _url(self, path: str, extra: dict[str, str] | None = None) -> str:
        params = {"access_token": self.token}
        if extra:
            params.update(extra)
        qs = urllib.parse.urlencode(params)
        return f"{GITCODE_API}/repos/{self.owner_enc}/{self.name_enc}{path}?{qs}"

    def list_releases(self, per_page: int = 100) -> list[dict[str, Any]]:
        results: list[dict[str, Any]] = []
        page = 1
        while True:
            self._pace()
            url = self._url("/releases", {"page": str(page), "per_page": str(per_page), "direction": "desc"})
            _, body, _ = http_request("GET", url, headers={"Accept": "application/json"})
            batch = json.loads(body.decode("utf-8"))
            if not batch:
                break
            results.extend(batch)
            if len(batch) < per_page or page >= 5:
                break
            page += 1
        return results

    def get_release_by_tag(self, tag: str) -> dict[str, Any] | None:
        self._pace()
        enc = urllib.parse.quote(tag, safe="")
        status, body, _ = http_request(
            "GET",
            self._url(f"/releases/tags/{enc}"),
            headers={"Accept": "application/json"},
            allow_statuses={404},
        )
        if status == 404:
            return None
        return json.loads(body.decode("utf-8"))

    def ensure_release(
        self,
        *,
        tag: str,
        name: str,
        body_text: str,
        target_commitish: str,
        is_prerelease: bool,
        mark_latest: bool = False,
        update_existing: bool = False,
    ) -> dict[str, Any]:
        existing = self.get_release_by_tag(tag)
        desired_status: str | None = "latest" if mark_latest else None
        if existing is not None:
            needs_latest = mark_latest and existing.get("release_status") != "latest"
            if update_existing or needs_latest:
                self._pace()
                enc = urllib.parse.quote(tag, safe="")
                patch_dict: dict[str, Any] = {
                    "name": name,
                    "body": body_text,
                }
                if desired_status is not None:
                    patch_dict["release_status"] = desired_status
                elif is_prerelease:
                    patch_dict["release_status"] = "pre"
                payload = json.dumps(patch_dict).encode("utf-8")
                _, resp_body, _ = http_request(
                    "PATCH",
                    self._url(f"/releases/{enc}"),
                    headers={"Content-Type": "application/json", "Accept": "application/json"},
                    data=payload,
                )
                return json.loads(resp_body.decode("utf-8"))
            return existing

        self._pace()
        body_dict: dict[str, Any] = {
            "tag_name": tag,
            "name": name,
            "body": body_text,
            "target_commitish": target_commitish or "main",
        }
        # Only mark real stable releases as "latest" (never feed-* releases).
        # Omit release_status for pre-releases to avoid GitCode's 20-prerelease cap.
        if desired_status == "latest":
            body_dict["release_status"] = "latest"
        payload = json.dumps(body_dict).encode("utf-8")
        for attempt in range(2):
            status, resp_body, _ = http_request(
                "POST",
                self._url("/releases"),
                headers={"Content-Type": "application/json", "Accept": "application/json"},
                data=payload,
                allow_statuses={400},
            )
            if 200 <= status < 300:
                return json.loads(resp_body.decode("utf-8"))
            text = resp_body.decode("utf-8", errors="replace")
            if attempt == 0 and "pre-release" in text.lower() and "release_status" in body_dict:
                log(f"GitCode pre-release cap hit for '{tag}'; retrying without release_status...")
                body_dict.pop("release_status", None)
                payload = json.dumps(body_dict).encode("utf-8")
                continue
            if "image repository" in text.lower():
                raise RuntimeError(
                    f"GitCode repository '{self.owner}/{self.name}' is still a read-only Pull Mirror "
                    "(image repository). Disable Pull Mirror in GitCode project settings so GitHub Actions "
                    "can push code, tags, and releases to this single repository."
                )
            raise RuntimeError(f"HTTP {status} creating release '{tag}': {text[:500]}")
        raise AssertionError("unreachable")

    def delete_attachment(self, tag: str, attach_id: int | str) -> None:
        self._pace()
        enc_tag = urllib.parse.quote(tag, safe="")
        enc_id = urllib.parse.quote(str(attach_id), safe="")
        http_request("DELETE", self._url(f"/releases/{enc_tag}/attach_files/{enc_id}"), allow_statuses={204, 404})

    def upload_attachment(self, tag: str, file_name: str, path: Path) -> None:
        self._pace()
        enc_tag = urllib.parse.quote(tag, safe="")
        _, body, _ = http_request(
            "GET",
            self._url(f"/releases/{enc_tag}/upload_url", {"file_name": file_name}),
            headers={"Accept": "application/json"},
        )
        info = json.loads(body.decode("utf-8"))
        upload_url = info["url"]
        upload_headers = dict(info.get("headers") or {})
        size = path.stat().st_size
        upload_headers.setdefault("Content-Length", str(size))
        for attempt in range(1, 4):
            with path.open("rb") as fh:
                req = urllib.request.Request(upload_url, data=fh, headers=upload_headers, method="PUT")
                try:
                    with urllib.request.urlopen(req, timeout=300) as resp:
                        if 200 <= resp.status < 300:
                            log(f"Uploaded {file_name} ({size} bytes) -> {tag}")
                            return
                        raise RuntimeError(f"Unexpected upload status {resp.status}")
                except Exception as err:
                    if attempt == 3:
                        raise RuntimeError(f"Upload failed for {file_name}: {err}") from err
                    wait = 2.0 ** attempt
                    log(f"Upload retry for {file_name} in {wait:.1f}s: {err}")
                    time.sleep(wait)


def existing_attachments(release: dict[str, Any]) -> dict[str, dict[str, Any]]:
    out: dict[str, dict[str, Any]] = {}
    for asset in release.get("assets") or []:
        if asset.get("type") == "attach" and asset.get("name"):
            out[asset["name"]] = asset
    return out


def sync_release(
    gh: GitHubClient,
    gc: GitCodeClient,
    gh_release: dict[str, Any],
    dry_run: bool,
    *,
    mark_latest: bool = False,
    update_existing: bool = False,
) -> None:
    tag = gh_release["tag_name"]
    name = gh_release.get("name") or tag
    body = gh_release.get("body") or f"Mirror of {tag}"
    prerelease = bool(gh_release.get("prerelease"))
    assets = gh_release.get("assets") or []

    log(f"Syncing release {tag} (prerelease={prerelease}, assets={len(assets)})")
    if dry_run:
        return

    gc_rel = gc.ensure_release(
        tag=tag,
        name=name,
        body_text=body,
        target_commitish="main",
        is_prerelease=prerelease,
        mark_latest=mark_latest,
        update_existing=update_existing,
    )
    existing = existing_attachments(gc_rel)

    with tempfile.TemporaryDirectory(prefix="mono-mirror-") as tmp:
        tmp_dir = Path(tmp)
        checksums: dict[str, str] = {}
        sums_asset = next((a for a in assets if a["name"] == "SHA256SUMS.txt"), None)
        if sums_asset:
            sums_path = tmp_dir / "SHA256SUMS.txt"
            gh.download_asset(sums_asset, sums_path)
            checksums = parse_checksums(sums_path.read_text(encoding="utf-8", errors="replace"))

        def mirror_asset(asset: dict[str, Any]) -> None:
            fname = asset["name"]
            expected_size = int(asset["size"])
            current = existing.get(fname)
            if current and int(current.get("size") or -1) == expected_size:
                log(f"Skipping {fname} (already present with size {expected_size})")
                return

            local_path = tmp_dir / fname
            if not local_path.exists():
                gh.download_asset(asset, local_path)

            actual_size = local_path.stat().st_size
            if actual_size != expected_size:
                raise RuntimeError(f"Size mismatch for {fname}: expected {expected_size}, got {actual_size}")
            if fname in checksums:
                actual_sha = sha256_file(local_path)
                if actual_sha != checksums[fname]:
                    raise RuntimeError(f"SHA256 mismatch for {fname}: expected {checksums[fname]}, got {actual_sha}")

            if current and current.get("id") is not None:
                log(f"Replacing outdated attachment {fname} (id={current['id']})")
                gc.delete_attachment(tag, current["id"])

            gc.upload_attachment(tag, fname, local_path)

        if assets:
            workers = min(UPLOAD_WORKERS, len(assets))
            with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
                futures = [pool.submit(mirror_asset, asset) for asset in assets]
                for future in concurrent.futures.as_completed(futures):
                    future.result()


def sync_feed_release(gc: GitCodeClient, channel: str, feed_bytes: bytes, dry_run: bool) -> None:
    tag = f"feed-{channel}"
    file_name = f"releases.{channel}.json"
    log(f"Updating feed release {tag} ({len(feed_bytes)} bytes)")
    if dry_run:
        return

    gc_rel = gc.ensure_release(
        tag=tag,
        name=f"Mono Update Feed ({channel})",
        body_text=(
            f"Auto-synced static feed for `{channel}`.\n\n"
            f"Direct download: `https://gitcode.com/{gc.owner}/{gc.name}/releases/download/{tag}/{file_name}`"
        ),
        target_commitish="main",
        is_prerelease=channel.endswith("-nightly"),
        mark_latest=False,
        update_existing=False,
    )
    existing = existing_attachments(gc_rel)
    old = existing.get(file_name)
    if old and old.get("id") is not None:
        log(f"Deleting previous feed attachment {file_name} (id={old['id']})")
        gc.delete_attachment(tag, old["id"])

    with tempfile.TemporaryDirectory(prefix="mono-feed-") as tmp:
        path = Path(tmp) / file_name
        path.write_bytes(feed_bytes)
        gc.upload_attachment(tag, file_name, path)


def prune_old_attachments(
    gc: GitCodeClient,
    protected_versions: set[str],
    keep_nightly: int,
    keep_stable: int,
    dry_run: bool,
) -> None:
    releases = gc.list_releases()
    regular = [r for r in releases if not str(r.get("tag_name") or "").startswith("feed-")]
    regular.sort(key=lambda r: str(r.get("created_at") or ""), reverse=True)

    nightly = [r for r in regular if is_nightly_release(r)]
    stable = [r for r in regular if not is_nightly_release(r)]

    def prune_group(group: list[dict[str, Any]], keep: int, label: str) -> None:
        if keep < 0:
            return
        for rel in group[keep:]:
            tag = str(rel.get("tag_name") or "")
            ver = tag_to_version(tag)
            if ver in protected_versions:
                log(f"Keeping {label} {tag} (still referenced by active feed)")
                continue
            for asset in rel.get("assets") or []:
                if asset.get("type") != "attach":
                    continue
                fname = str(asset.get("name") or "")
                if not any(fname.endswith(sfx) for sfx in PRUNABLE_SUFFIXES):
                    continue
                attach_id = asset.get("id")
                if attach_id is None:
                    continue
                log(f"Pruning old {label} attachment {tag}/{fname} (id={attach_id})")
                if not dry_run:
                    gc.delete_attachment(tag, attach_id)

    prune_group(nightly, keep_nightly, "nightly")
    prune_group(stable, keep_stable, "stable")


def select_target_releases(gh: GitHubClient, target: str) -> list[dict[str, Any]]:
    if target == "all":
        releases = gh.list_releases(per_page=100)
        # Sync oldest -> newest so GitCode's release ordering mirrors GitHub cleanly.
        releases.sort(key=lambda r: str(r.get("published_at") or r.get("created_at") or ""))
        return releases
    if target and target != "latest-both":
        return [gh.get_release_by_tag(target)]
    releases = gh.list_releases(per_page=30)
    latest_stable = next((r for r in releases if not is_nightly_release(r)), None)
    latest_nightly = next((r for r in releases if is_nightly_release(r)), None)
    selected: list[dict[str, Any]] = []
    if latest_stable:
        selected.append(latest_stable)
    if latest_nightly:
        selected.append(latest_nightly)
    return selected


def main() -> int:
    parser = argparse.ArgumentParser(description="Mirror Mono GitHub Releases to AtomGit / GitCode.")
    parser.add_argument("--github-repo", default=os.environ.get("GITHUB_REPO", "wakusei0413/Mono"))
    parser.add_argument(
        "--gitcode-repo",
        default=os.environ.get("GITCODE_REPO", "wakusei0413/Mono"),
    )
    parser.add_argument("--tag", default=os.environ.get("RELEASE_TAG", "latest-both"))
    parser.add_argument("--keep-nightly", type=int, default=int(os.environ.get("KEEP_NIGHTLY_RELEASES", "30")))
    parser.add_argument("--keep-stable", type=int, default=int(os.environ.get("KEEP_STABLE_RELEASES", "-1")))
    parser.add_argument("--update-existing", action="store_true")
    parser.add_argument("--skip-prune", action="store_true")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()

    update_existing = args.update_existing or os.environ.get("UPDATE_EXISTING", "").lower() == "true"

    gitcode_token = os.environ.get("GITCODE_TOKEN", "").strip()
    if not gitcode_token and not args.dry_run:
        log("GITCODE_TOKEN is not set; skipping mirror sync.")
        return 0

    gh = GitHubClient(args.github_repo, os.environ.get("GITHUB_TOKEN"))
    gc = GitCodeClient(args.gitcode_repo, gitcode_token or "dry-run")

    targets = select_target_releases(gh, args.tag.strip())
    if not targets:
        log("No matching GitHub releases found.")
        return 0

    latest_stable_tag: str | None = None
    if args.tag.strip() in ("", "latest-both", "all"):
        latest_stable_tag = next(
            (r["tag_name"] for r in reversed(targets) if not is_nightly_release(r)),
            None,
        )
    else:
        all_releases = gh.list_releases(per_page=30)
        latest_stable_tag = next(
            (r["tag_name"] for r in all_releases if not is_nightly_release(r)),
            None,
        )

    for rel in targets:
        sync_release(
            gh,
            gc,
            rel,
            args.dry_run,
            mark_latest=(rel.get("tag_name") == latest_stable_tag),
            update_existing=update_existing,
        )

    # Also ensure every active feed version is present before publishing feeds.
    feeds: dict[str, bytes] = {}
    for ch in CHANNELS:
        raw = gh.fetch_static_feed(ch)
        if raw is not None:
            feeds[ch] = raw

    protected = protected_versions_from_feeds(feeds)
    log(f"Protected versions from active feeds: {sorted(protected)}")

    for ch, raw in feeds.items():
        sync_feed_release(gc, ch, raw, args.dry_run)

    if not args.skip_prune:
        if args.dry_run and not gitcode_token:
            log("Skipping retention prune preview in --dry-run mode (GITCODE_TOKEN not set).")
        else:
            prune_old_attachments(gc, protected, args.keep_nightly, args.keep_stable, args.dry_run)

    log("Mirror sync completed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
