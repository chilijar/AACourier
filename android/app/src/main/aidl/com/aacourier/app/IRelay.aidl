// Shizuku UserService 的 AIDL 接口——实现类（RelayService）会被
// Shizuku 服务端（shell uid）实例化，在本 App 进程外以 shell 特权跑。
package com.aacourier.app;

interface IRelay {
    boolean start(String binaryPath, int listenPort, int targetPort);
    void stop();
}
