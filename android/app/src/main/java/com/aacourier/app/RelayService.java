package com.aacourier.app;

import android.os.IBinder;

import java.io.File;

/**
 * Shizuku UserService 的 shell 侧实现（AA 18.1+ uid 墙的桥——docs
 * wireless-protocol.md §8.14）。本类经 Shizuku.bindUserService 在其
 * 服务进程（shell uid）内实例化：start() 以 shell 身份 exec 中继二进制
 * （librelay.so——监听 5280 搬运 5277），AA server 看到的连接方即 shell。
 */
public class RelayService extends IRelay.Stub {

    private Process relayProc;

    @Override
    public boolean start(String binaryPath, int listenPort, int targetPort) {
        try {
            stop();
            File bin = new File(binaryPath);
            if (!bin.canExecute()) {
                android.util.Log.e("AACourier", "中继不可执行: " + binaryPath);
                return false;
            }
            relayProc = new ProcessBuilder(bin.getAbsolutePath(),
                    String.valueOf(listenPort), String.valueOf(targetPort))
                    .redirectErrorStream(true)
                    .start();
            android.util.Log.i("AACourier", "Shizuku 中继已 exec（shell uid）");
            return true;
        } catch (Throwable t) {
            android.util.Log.e("AACourier", "中继 exec 失败", t);
            return false;
        }
    }

    @Override
    public void stop() {
        if (relayProc != null) {
            relayProc.destroy();
            relayProc = null;
        }
    }
}
