// Website hardening for TCASH's pool (CHANGES POOL-7, internal audit 2026-12-04 FC-22).

// A miner's address in a URL or query: letters and digits only (TCASH addresses are Base58 or
// Bech32m), at most 128 characters. Anything else is not a miner page and never reaches a
// template or a Redis MATCH pattern.
var MINER_ADDRESS = /^[A-Za-z0-9]{1,128}$/;

exports.minerAddress = function (raw) {
    if (typeof raw !== 'string') return null;
    var address = raw.split('.')[0];
    return MINER_ADDRESS.test(address) ? address : null;
};

// Browser-side limits for every response. Scripts and styles come from this site and the CDN
// the upstream pages use (cdnjs); the pages still have inline scripts, hence 'unsafe-inline'.
exports.CONTENT_SECURITY_POLICY = [
    "default-src 'self'",
    "script-src 'self' 'unsafe-inline' https://cdnjs.cloudflare.com",
    "style-src 'self' 'unsafe-inline' https://cdnjs.cloudflare.com https://fonts.googleapis.com",
    "font-src 'self' https://cdnjs.cloudflare.com https://fonts.gstatic.com",
    "img-src 'self' data:",
    "connect-src 'self'",
    "frame-src https://ghbtns.com",
    "object-src 'none'",
    "base-uri 'self'",
    "form-action 'self'",
    "frame-ancestors 'none'"
].join('; ');

exports.securityHeaders = function (req, res, next) {
    res.setHeader('Content-Security-Policy', exports.CONTENT_SECURITY_POLICY);
    res.setHeader('X-Content-Type-Options', 'nosniff');
    res.setHeader('X-Frame-Options', 'DENY');
    res.setHeader('Referrer-Policy', 'same-origin');
    next();
};

// Renders /workers/<address> for this request only. Upstream stored the address on the shared
// stats object and re-rendered the shared page cache, so /miner_stats then served one visitor's
// (unescaped) address to everyone else for up to 30 s.
exports.renderMinerPage = function (templates, context, address, balances) {
    var stats = Object.assign({}, context.stats, {address: address, balances: balances || []});
    var page = templates.miner_stats({
        poolsConfigs: context.poolConfigs,
        stats: stats,
        portalConfig: context.portalConfig
    });
    return templates.index({
        page: page,
        selected: 'miner_stats',
        stats: stats,
        poolConfigs: context.poolConfigs,
        portalConfig: context.portalConfig
    });
};
