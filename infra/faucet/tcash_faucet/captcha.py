"""The captcha hook (infra/faucet/README.md, "Captcha").

The provider is a setting, `FAUCET_CAPTCHA`: `hcaptcha`, `turnstile` (Cloudflare) or `none` (tests and
private runs only). Both providers have a free tier and the same server-side check: POST the secret,
the browser's token and the client IP to the provider's `siteverify` URL and read `success`.
"""

import json
import logging
import urllib.parse
import urllib.request

log = logging.getLogger("tcash-faucet.captcha")

PROVIDERS = {
    "hcaptcha": {
        "verify_url": "https://api.hcaptcha.com/siteverify",
        "script": "https://js.hcaptcha.com/1/api.js",
        "widget_class": "h-captcha",
        "token_field": "h-captcha-response",
        "origins": ["https://hcaptcha.com", "https://*.hcaptcha.com"],
    },
    "turnstile": {
        "verify_url": "https://challenges.cloudflare.com/turnstile/v0/siteverify",
        "script": "https://challenges.cloudflare.com/turnstile/v0/api.js",
        "widget_class": "cf-turnstile",
        "token_field": "cf-turnstile-response",
        "origins": ["https://challenges.cloudflare.com"],
    },
}


class Captcha:
    def __init__(self, provider, site_key="", secret="", verify_url="", timeout=10):
        self.provider = provider
        self.site_key = site_key
        self.secret = secret
        self.timeout = timeout
        self.spec = PROVIDERS.get(provider)
        self.verify_url = verify_url or (self.spec["verify_url"] if self.spec else "")

    @property
    def enabled(self):
        return self.provider != "none"

    def verify(self, token, remote_ip):
        """True if the provider accepts `token`. With no provider, always True."""
        if not self.enabled:
            return True
        if not token or len(token) > 4096:
            return False
        body = urllib.parse.urlencode({"secret": self.secret, "response": token, "remoteip": remote_ip}).encode()
        req = urllib.request.Request(self.verify_url, data=body, method="POST",
                                     headers={"Content-Type": "application/x-www-form-urlencoded"})
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                reply = json.loads(resp.read())
        except (OSError, ValueError) as e:
            log.warning("captcha check failed: %s", e)
            return False
        return reply.get("success") is True
