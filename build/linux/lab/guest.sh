#!/bin/bash
# Only run in an offline disposable guest root, with two loopback-only QEMU NICs.
set -euo pipefail
test -f /.dockerenv
test -s /access.pub
name=$1
[[ $name =~ ^(d12|d13|u22|u24)$ && -d /vm && ! -e /home/lab ]]
mkdir -p /tmp/root
useradd -m -s /bin/bash -G sudo,audio lab
install -d -m700 -o lab -g lab /home/lab/.ssh
install -m600 -o lab -g lab /access.pub /home/lab/.ssh/authorized_keys
echo 'lab ALL=(ALL:ALL) NOPASSWD:ALL' > /etc/sudoers.d/lab
chmod 0440 /etc/sudoers.d/lab
echo 'PasswordAuthentication no' > /etc/ssh/sshd_config.d/lab.conf
ssh-keygen -A
if [ -d /etc/lightdm ]; then
    mkdir -p /etc/lightdm/lightdm.conf.d
    cat > /etc/lightdm/lightdm.conf.d/90-lab.conf <<'EOF'
[Seat:*]
autologin-user=lab
autologin-session=xfce
user-session=xfce
greeter-session=lightdm-gtk-greeter
EOF
else
    cat > /etc/gdm3/custom.conf <<'EOF'
[daemon]
WaylandEnable=false
AutomaticLoginEnable=true
AutomaticLogin=lab
DefaultSession=ubuntu-xorg.desktop
EOF
    touch /home/lab/gnome-initial-setup-done
    mkdir -p /home/lab/.config
    echo yes >/home/lab/.config/gnome-initial-setup-done
    chown -R lab:lab /home/lab/.config
fi
cat >/usr/local/sbin/lab-net <<'EOF'
#!/bin/bash
set -eu
for i in {1..50}; do [ -e /sys/class/net/eth1 ] && break; sleep .2; done
while read -r mac; do
    nic=${mac%% *}
    addr=${mac##* }
    ip link set "$nic" up
    case $addr in
      *:00:01) ip addr replace 10.0.2.15/24 dev "$nic";;
      *:01:*) id=$((16#${addr##*:})); ip addr replace "192.168.88.$id/24" dev "$nic";;
    esac
done < <(for file in /sys/class/net/eth*/address; do echo "$(basename "$(dirname "$file")") $(cat "$file")"; done)
EOF
chmod +x /usr/local/sbin/lab-net
cat >/etc/systemd/system/lab-net.service <<'EOF'
[Unit]
Description=Private lab interfaces
After=systemd-udev-trigger.service
Before=ssh.service
[Service]
Type=oneshot
ExecStart=/usr/local/sbin/lab-net
RemainAfterExit=yes
[Install]
WantedBy=multi-user.target
EOF
systemctl enable lab-net.service ssh.service
systemctl mask NetworkManager.service systemd-networkd.service systemd-networkd.socket apt-daily.timer apt-daily-upgrade.timer
systemctl set-default graphical.target
tar --one-file-system --exclude=./dev --exclude=./proc --exclude=./sys --exclude=./run --exclude=./vm --exclude=./tmp --exclude=./access.pub --exclude=./guest.sh --exclude=./.dockerenv --exclude=./etc/hostname --exclude=./etc/hosts --exclude=./etc/resolv.conf -C / -cf - . | tar -xf - -C /tmp/root
cd /tmp/root
mkdir -p dev proc sys run tmp
chmod 1777 tmp
echo "$name" >etc/hostname
printf '127.0.0.1 localhost\n127.0.1.1 %s\n' "$name" >etc/hosts
echo '/dev/vda / ext4 defaults 0 1' >etc/fstab
truncate -s0 etc/machine-id
cp /boot/vmlinuz-* "/vm/$name.kernel"
cp /boot/initrd.img-* "/vm/$name.initrd"
truncate -s 9G "/vm/$name.img"
mkfs.ext4 -F -q -E lazy_itable_init=1 -d . "/vm/$name.img"
chown "$2" /vm/"$name".{kernel,initrd,img}
