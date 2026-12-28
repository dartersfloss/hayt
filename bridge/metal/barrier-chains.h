// Transitive barrier-wait tracking inside an open Metal 4 compute encoder.
//
// In D3D12, barriers on one resource compose transitively:
//   dispatch -> render (read), then render (read) -> dispatch
// requires the second dispatch to wait for the first. Inside an open compute
// encoder, the render stage has no GPU work to wait on, so without tracking the
// intermediate read-to-read transition, the two dispatches may overlap.
//
// Bit 10 (SCOPE_CHAINED) marks read-to-read tracking records emitted by
// list/metal.rs so they never collide with bit 9 (ResourceAlias visibility).
// Plain C so tools/tests/barrier-chains.sh tests it without a Metal device.

static u64 barrier_chains_seq;
static u64 barrier_chains_from[4][4];

static void barrier_chains_reset(void)
{
    memset(barrier_chains_from, 0, sizeof(barrier_chains_from));
}

static u64 barrier_chains(u64 flags)
{
    const u64 seq = ++barrier_chains_seq;
    u64 upto[4] = { 0 };
    u64 add = 0;
    for (int b = 0; b < 4; b++) {
        if (!(flags >> b & 1)) continue;
        for (int x = 0; x < 4; x++) {
            if (barrier_chains_from[b][x] > upto[x]) upto[x] = barrier_chains_from[b][x];
        }
    }
    for (int x = 0; x < 4; x++) {
        if (flags >> x & 1) upto[x] = seq;
    }
    for (int s = 0; s < 4; s++) {
        if (!(flags >> (4 + s) & 1)) continue;
        for (int x = 0; x < 4; x++) {
            if (upto[x] <= barrier_chains_from[s][x]) continue;
            barrier_chains_from[s][x] = upto[x];
            if (x < 3 && s < 3 && !(flags >> x & 1)) add |= 1ull << x;
        }
    }
    if (!add) return flags;
    return flags | add | (1ull << 8);
}
