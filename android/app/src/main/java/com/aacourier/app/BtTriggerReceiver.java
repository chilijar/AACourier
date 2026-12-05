package com.aacourier.app;

import android.bluetooth.BluetoothDevice;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/**
 * 车机蓝牙触发（上车无感的入口信号）。
 *
 * 手机与车机 BT 的自动回连（标准行为——用户配过一次即每次上车自动）
 * 触发 ACL_CONNECTED 广播；命中已存车机 MAC 即拉起待命服务（本广播在
 * Android 12+ 的前台服务后台启动白名单内——官方豁免，无需任何点击）。
 *
 * 定位：BT 比 WiFi 早几秒连上——正好用来预热 AA server（无障碍自动化），
 * 随后 WiFi 加入（watcher 网络回调）→ mDNS → 桥自动开。全程零操作。
 */
public class BtTriggerReceiver extends BroadcastReceiver {

    @Override
    public void onReceive(Context context, Intent intent) {
        String action = intent == null ? null : intent.getAction();
        if (!BluetoothDevice.ACTION_ACL_CONNECTED.equals(action)) {
            return;
        }
        BluetoothDevice dev = intent.getParcelableExtra(BluetoothDevice.EXTRA_DEVICE);
        if (dev == null) {
            return;
        }
        String carMac = context.getSharedPreferences("aacourier", Context.MODE_PRIVATE)
                .getString("btmac", "");
        if (carMac == null || carMac.isEmpty()) {
            return; // 未配置蓝牙触发
        }
        String mac = dev.getAddress();
        if (!carMac.equalsIgnoreCase(mac)) {
            return; // 手表/耳机等——只认车机
        }
        android.util.Log.i("AACourier", "车机 BT 接入（" + mac + "）——预热 server + 待命");
        AaWatcherService.trigger(context);
    }
}
