#!/usr/bin/env bash
# Safe deploy / rollback for P1 optimized StarryOS kernel (aka-00-sg2002).
# Only replaces starryos.uimg on the VFAT boot partition (SD card partition 1).
# Preserves original kernel as starryos.uimg.bak_orig on first deploy.
#
# Usage (inside WSL2 after usbipd attach):
#   bash scripts/deploy_p1_uimg.sh                # auto-detect SD VFAT boot partition & deploy P1
#   bash scripts/deploy_p1_uimg.sh --status       # check partition & current starryos.uimg
#   bash scripts/deploy_p1_uimg.sh --rollback     # restore original starryos.uimg.bak_orig
#   bash scripts/deploy_p1_uimg.sh --boot /dev/sdX1

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
P1_UIMG="${P1_UIMG:-$REPO_DIR/out/aka-00-sg2002-p1/starryos.uimg}"
ORIG_BACKUP="$REPO_DIR/../../backups/sd_boot/starryos.uimg"
BOOT_DEV=""
MNT_DIR=""
MODE="apply"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --status)   MODE="status"; shift ;;
        --rollback) MODE="rollback"; shift ;;
        --boot)     BOOT_DEV="${2:?missing device for --boot}"; shift 2 ;;
        -h|--help)
            sed -n '2,12p' "$0"
            exit 0
            ;;
        *)
            echo "[ERR] unknown arg: $1" >&2
            exit 2
            ;;
    esac
done

detect_boot_dev() {
    if [[ -n "$BOOT_DEV" ]]; then
        return 0
    fi
    local cand
    for cand in $(lsblk -nrpo NAME,FSTYPE,LABEL | awk '$2=="vfat" {print $1}'); do
        local sz
        sz=$(lsblk -nrbo SIZE "$cand" 2>/dev/null || echo 0)
        # 60 MiB boot partition (~55-70 MB)
        if (( sz >= 40000000 && sz <= 90000000 )); then
            BOOT_DEV="$cand"
            return 0
        fi
    done
    echo "[ERR] Could not auto-detect SD card VFAT boot partition (~60M)." >&2
    echo "      Attach SD card via usbipd or pass --boot /dev/sdX1." >&2
    exit 1
}

cleanup() {
    if [[ -n "$MNT_DIR" && -d "$MNT_DIR" ]]; then
        sudo umount "$MNT_DIR" 2>/dev/null || true
        rmdir "$MNT_DIR" 2>/dev/null || true
    fi
}
trap cleanup EXIT

detect_boot_dev
echo "[INFO] Target VFAT boot partition: $BOOT_DEV"

if [[ "$MODE" == "status" ]]; then
    MNT_DIR="$(mktemp -d /tmp/sg2002-boot.XXXXXX)"
    sudo mount "$BOOT_DEV" "$MNT_DIR"
    ls -lh "$MNT_DIR"
    mkimage -l "$MNT_DIR/starryos.uimg" | grep -E 'Created|Data Size|Load Address|Entry Point|Hash'
    exit 0
fi

if [[ "$MODE" == "rollback" ]]; then
    MNT_DIR="$(mktemp -d /tmp/sg2002-boot.XXXXXX)"
    sudo mount "$BOOT_DEV" "$MNT_DIR"
    if [[ -f "$MNT_DIR/starryos.uimg.bak_orig" ]]; then
        sudo cp -f "$MNT_DIR/starryos.uimg.bak_orig" "$MNT_DIR/starryos.uimg"
    elif [[ -f "$ORIG_BACKUP" ]]; then
        echo "[WARN] starryos.uimg.bak_orig not on card; restoring from $ORIG_BACKUP"
        sudo cp -f "$ORIG_BACKUP" "$MNT_DIR/starryos.uimg"
    else
        echo "[ERR] No backup starryos.uimg found!" >&2
        exit 1
    fi
    sync
    echo "[OK] Rolled back starryos.uimg:"
    mkimage -l "$MNT_DIR/starryos.uimg" | grep -E 'Data Size|Hash value'
    exit 0
fi

# Apply P1 uimg
if [[ ! -f "$P1_UIMG" ]]; then
    echo "[ERR] P1 kernel image not found: $P1_UIMG" >&2
    exit 1
fi
if ! command -v mkimage >/dev/null 2>&1; then
    echo "[ERR] mkimage not installed (sudo apt-get install -y u-boot-tools)" >&2
    exit 1
fi

echo "[INFO] Verifying P1 FIT image: $P1_UIMG"
mkimage -l "$P1_UIMG" | grep -E 'FIT description|Data Size|Load Address|Entry Point|Hash'

MNT_DIR="$(mktemp -d /tmp/sg2002-boot.XXXXXX)"
sudo mount "$BOOT_DEV" "$MNT_DIR"

if [[ -f "$MNT_DIR/starryos.uimg" && ! -f "$MNT_DIR/starryos.uimg.bak_orig" ]]; then
    echo "[INFO] Saving original kernel to starryos.uimg.bak_orig"
    sudo cp -p "$MNT_DIR/starryos.uimg" "$MNT_DIR/starryos.uimg.bak_orig"
fi

echo "[INFO] Writing P1 starryos.uimg to $BOOT_DEV ..."
sudo cp -f "$P1_UIMG" "$MNT_DIR/starryos.uimg.new"
sudo mv -f "$MNT_DIR/starryos.uimg.new" "$MNT_DIR/starryos.uimg"
sync

# Verify checksum on card matches source
SRC_SHA="$(sha256sum "$P1_UIMG" | awk '{print $1}')"
DST_SHA="$(sha256sum "$MNT_DIR/starryos.uimg" | awk '{print $1}')"
if [[ "$SRC_SHA" != "$DST_SHA" ]]; then
    echo "[ERR] SHA-256 mismatch after write! Restoring backup..." >&2
    if [[ -f "$MNT_DIR/starryos.uimg.bak_orig" ]]; then
        sudo cp -f "$MNT_DIR/starryos.uimg.bak_orig" "$MNT_DIR/starryos.uimg"
        sync
    fi
    exit 1
fi

echo "[OK] P1 starryos.uimg deployed and SHA-256 verified ($DST_SHA)."
sync
