#!/bin/sh
# Unit tests for transitive barrier-wait rules in bridge/metal/barrier-chains.h.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cat > "$tmp/check.c" <<'C'
#include <assert.h>
#include <stdio.h>
#include <string.h>
typedef unsigned long long u64;
#include "barrier-chains.h"

enum { D = 1, B = 2, A = 4, R = 8, VIS = 256, CHAINED = 1024 };
#define TO(before, after) ((u64)(before) | (u64)(after) << 4)

int main(void)
{
    // dispatch -> render (read) -> dispatch: second dispatch waits for first dispatch.
    barrier_chains_reset();
    assert(barrier_chains(TO(D, R) | VIS) == (TO(D, R) | VIS));
    assert(barrier_chains(TO(R, D) | CHAINED) == (TO(R | D, D) | VIS | CHAINED));
    // Already waited for that dispatch; no extra wait added.
    assert(barrier_chains(TO(R, D) | CHAINED) == (TO(R, D) | CHAINED));
    // Newer work for render adds a new wait.
    assert(barrier_chains(TO(D, R)) == TO(D, R));
    assert(barrier_chains(TO(R, D) | CHAINED) == (TO(R | D, D) | VIS | CHAINED));
    // Multi-hop: accel -> render -> blit.
    barrier_chains_reset();
    assert(barrier_chains(TO(A, R)) == TO(A, R));
    assert(barrier_chains(TO(R, B) | CHAINED) == (TO(R | A, B) | VIS | CHAINED));
    // Bit 9 (ResourceAlias visibility) is never touched.
    assert((barrier_chains(TO(R, D) | CHAINED) & 512ULL) == 0);
    puts("barrier-chains: PASS");
    return 0;
}
C
clang -Wall -Wextra -Werror -I"$root/bridge/metal" "$tmp/check.c" -o "$tmp/check"
"$tmp/check"
