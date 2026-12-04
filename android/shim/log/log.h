/* AACourier Android 构建垫片：fdk-aac-sys 的 FDK 源在 __ANDROID__ 下引
 * AOSP 平台私有 API（log/log.h 头 + android_errorWriteLog 函数——NDK
 * 均不可见，liblog 只导出 __android_log_print）。
 * 本头转发到 NDK 的等价物，经 CXXFLAGS -I 注入。
 * android_errorWriteLog 内联定义（转发 logcat——FDK 的 SNET 安全校验
 * 日志保持可观测）。 */
#pragma once
#include <android/log.h>

#ifdef __cplusplus
extern "C" {
#endif

static void android_errorWriteLog(int tag, const char *text) {
    (void)tag;
    __android_log_print(ANDROID_LOG_ERROR, "FDK-AAC", "%s", text);
}

#ifdef __cplusplus
}
#endif
