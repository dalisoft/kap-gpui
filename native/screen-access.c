#define NAPI_VERSION 6
#include <node_api.h>
#include <CoreGraphics/CoreGraphics.h>

// Run in Kap itself so macOS checks the identity of the installed app.
static napi_value screen_access(napi_env env, napi_callback_info info) {
    size_t count = 1;
    napi_value argument, result;
    bool request = false;
    napi_get_cb_info(env, info, &count, &argument, NULL, NULL);
    if (count) napi_get_value_bool(env, argument, &request);
    bool allowed = true;
    if (__builtin_available(macOS 10.15, *)) {
        allowed = request ? CGRequestScreenCaptureAccess() : CGPreflightScreenCaptureAccess();
    }
    napi_get_boolean(env, allowed, &result);
    return result;
}

NAPI_MODULE_INIT() {
    napi_value function;
    napi_create_function(env, "screenAccess", NAPI_AUTO_LENGTH, screen_access, NULL, &function);
    return function;
}
