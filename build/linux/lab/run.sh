#!/bin/bash
# Local x86_64 release lab. No ports are published. Every boot uses a
# writable overlay on top of a pristine, read-only system disk.
set -euo pipefail
if [[ $# -lt 2 || $1 == "$2" ]]; then
    echo "Usage: bash build/linux/lab/run.sh d12 u24 [--rounds 2] [--switches 2] [--soak 0]" >&2
    exit 2
fi
cd "$(dirname "$0")/../../.."
lab="$PWD/build/linux/lab"
dir=${MINI_VM_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/mini-remote/x11-lab}
version=$(awk '/^Version:/ {print $2}' build/deb/control)
deb="${LINUX_OUT:-$PWD/dist}/mini-remote_${version}_amd64.deb"
test -s "$deb"
test -c /dev/kvm
test "$(uname -m)" = x86_64
umask 077
mkdir -p "$dir/images" "$dir/vm"
exec 9>"$dir/lab.lock"
flock -n 9 || { echo 'Another test owns this lab cache' >&2; exit 1; }
if [[ ! -s "$dir/vm/access" ]]; then
    ssh-keygen -q -t ed25519 -N '' -f "$dir/vm/access"
fi
for name in "$1" "$2"; do
    case "$name" in
        d12) base=debian:bookworm-slim; desktop=xfce ;;
        d13) base=debian:trixie-slim; desktop=xfce ;;
        u22) base=ubuntu:22.04; desktop=gnome ;;
        u24) base=ubuntu:24.04; desktop=gnome ;;
        *) echo 'Expected d12, d13, u22 or u24' >&2; exit 2 ;;
    esac
    if [[ ! -s "$dir/images/$name.ready" ]]; then
        docker build --build-arg BASE="$base" --build-arg DESKTOP="$desktop" \
            --build-arg UBUNTU_MIRROR -t "mini-remote-lab:$name" -f "$lab/Guestfile" "$lab"
        docker run --rm --network none -v "$dir/images:/vm" \
            -v "$dir/vm/access.pub:/access.pub:ro" -v "$lab/guest.sh:/guest.sh:ro" \
            "mini-remote-lab:$name" bash /guest.sh "$name" "$(id -u):$(id -g)"
        echo "$base" > "$dir/images/$name.ready"
    fi
done
runner=mini-remote-lab:qemu-$(id -u)
docker build -t "$runner" --build-arg UID_NUMBER="$(id -u)" -f "$lab/Runnerfile" "$lab"
extra=()
if [[ -n ${LINUX_PREVIOUS_DEB:-} ]]; then
    test -s "$LINUX_PREVIOUS_DEB"
    extra+=(-v "$(realpath "$LINUX_PREVIOUS_DEB"):/previous.deb:ro")
fi
docker run --rm --init --network none --device /dev/kvm --user "$(id -u):$(id -g)" \
    --group-add "$(stat -c %g /dev/kvm)" \
    -v "$dir/images:/images:ro" -v "$deb:/candidate.deb:ro" -v "$dir/vm:/vm" \
    -v "$lab:/tools:ro" "${extra[@]}" "$runner" bash /tools/start-vm.sh "$@"
