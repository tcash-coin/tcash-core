// verify(header, solution, personalization, n, k) -> boolean
//
// TCASH (CHANGES TB14e): ported from the raw V8 API of Node <= 10 to NAN, so the addon builds on
// current Node releases; the personalization must be exactly 8 bytes (the old code copied 8 bytes
// from whatever string it got, reading past a shorter one); all five arguments are required and
// checked; C++ exceptions (unsupported (n, k)) become JavaScript exceptions.
#include <nan.h>
#include <stdint.h>
#include <stdexcept>
#include <string>
#include <vector>

#include "crypto/equihash.h"

static bool verifyEH(const char *hdr, const std::vector<unsigned char> &soln,
                     const char *personalizationString, unsigned int N, unsigned int K) {
    crypto_generichash_blake2b_state state;
    EhInitialiseState(N, K, state, personalizationString);

    crypto_generichash_blake2b_update(&state, (const unsigned char*)hdr, 140);

    bool isValid;
    EhIsValidSolution(N, K, state, soln, isValid);

    return isValid;
}

NAN_METHOD(Verify) {
    if (info.Length() != 5) {
        return Nan::ThrowTypeError(
            "verify(header, solution, personalization, n, k) takes exactly 5 arguments");
    }
    if (!node::Buffer::HasInstance(info[0]) || !node::Buffer::HasInstance(info[1])) {
        return Nan::ThrowTypeError("First two arguments should be buffer objects.");
    }
    if (!info[2]->IsString()) {
        return Nan::ThrowTypeError("Third argument should be the personalization string.");
    }
    if (!info[3]->IsUint32() || !info[4]->IsUint32()) {
        return Nan::ThrowTypeError(
            "Fourth and fifth parameters should be equihash parameters (n, k)");
    }

    Nan::Utf8String personalization(info[2]);
    if (personalization.length() != 8) {
        return Nan::ThrowRangeError("The personalization must be exactly 8 bytes, e.g. \"TcashPoW\".");
    }

    v8::Local<v8::Object> header = info[0].As<v8::Object>();
    v8::Local<v8::Object> solution = info[1].As<v8::Object>();
    if (node::Buffer::Length(header) != 140) {
        info.GetReturnValue().Set(false);
        return;
    }

    const char *hdr = node::Buffer::Data(header);
    const char *soln = node::Buffer::Data(solution);
    std::vector<unsigned char> vecSolution(soln, soln + node::Buffer::Length(solution));

    unsigned int n = Nan::To<uint32_t>(info[3]).FromJust();
    unsigned int k = Nan::To<uint32_t>(info[4]).FromJust();

    try {
        info.GetReturnValue().Set(verifyEH(hdr, vecSolution, *personalization, n, k));
    } catch (const std::exception &e) {
        return Nan::ThrowRangeError(e.what());
    }
}

NAN_MODULE_INIT(Init) {
    Nan::SetMethod(target, "verify", Verify);
}

NODE_MODULE(equihashverify, Init)
