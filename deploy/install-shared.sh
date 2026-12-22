#!/bin/sh
# 安装共享 Wi-Fi 形态；接口名来自已有 AACourier 配置。保留有线管理连接。
set -eu
[ "$(id -u)" -eq 0 ] || { echo '请以 root 运行' >&2; exit 1; }
[ "$#" -ge 1 ] && [ "$#" -le 2 ] || { echo '用法：install-shared.sh <ARM64 release 目录> [--next-boot]' >&2; exit 2; }
mode=${2-}
[ -z "$mode" ] || [ "$mode" = --next-boot ] || exit 2
release=$(realpath "$1")
cd "$(dirname "$0")"
iface=$(sed -n 's/^AA_AP_IFACE=\([[:alnum:]_.-][[:alnum:]_.-]*\)$/\1/p' /etc/aacourier/aacourier.conf)
[ -n "$iface" ] && [ "$(nmcli -g GENERAL.TYPE device show "$iface")" = wifi ]
for file in aacourier aac-iap2 aac-wpp; do test -x "$release/$file"; done
for file in aacourier aac-iap2 aac-wpp; do
    install -m 0755 "$release/$file" "/usr/local/bin/$file.new"
    mv "/usr/local/bin/$file.new" "/usr/local/bin/$file"
done
install -d -m 0755 /usr/local/libexec/aacourier
install -m 0644 bluez_aa.py bluez_car.py roles.py shared_wifi.py native_dmc.py pair_phone.py /usr/local/libexec/aacourier/
install -m 0644 systemd/aacourier-shared.service systemd/aacourier-bluetooth.service systemd/aacourier-pair-phone.service /etc/systemd/system/
systemd-analyze verify aacourier-shared.service aacourier-bluetooth.service aacourier-pair-phone.service
systemctl daemon-reload
# 只关闭明确绑定到共享接口的 Wi-Fi 自动连接，保留配置及密码。
nmcli -t -f UUID,TYPE connection show | while IFS=: read -r uuid type; do
    case "$type" in wifi|802-11-wireless) ;; *) continue ;; esac
    [ "$(nmcli -g connection.interface-name connection show "$uuid")" = "$iface" ] || continue
    nmcli connection modify "$uuid" connection.autoconnect no
done
if [ "$mode" = --next-boot ]; then
    systemctl disable aacourier.service aacourier-bluetooth.service aacourier-dhcp.service
    systemctl enable aacourier-shared.service
    exit 0
fi
systemctl disable --now aacourier.service aacourier-bluetooth.service aacourier-dhcp.service
if [ "$(nmcli -g GENERAL.STATE device show "$iface" | cut -d' ' -f1)" = 100 ]; then
    nmcli --wait 10 device disconnect "$iface"
fi
systemctl enable --now aacourier-shared.service
