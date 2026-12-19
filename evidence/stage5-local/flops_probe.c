// flops_probe.c — R-2 机器上限探针（C 对照）重建版，阶段 5 I-7。
//
// 来源：`evidence/rework-r2/flops_probe_summary.txt`（2026-12-15 两次运行的
// 结论与数字；原源码在 /tmp/flops_probe.c，服务重启后 /tmp 被清空、源码未存档）。
// 本文件按该摘要的描述重建，不是原源码的逐字恢复：单线程；(a) 纯 AVX2 FMA
// 上限；(b) 纯 AVX-512 FMA 上限；(c) direct.rs v1 同构的行式点积（每行 272 次
// 点积、每次横向约简）；(d) blocked-8 行块；(e) AVX-512 行式。权重/输入与
// Rust 同构（L1 128×64、L2 128×128、Q 16×128，20,000 行）。
// 每行 272 次点积 = L1 128（长 64）+ L2 128（长 128）+ Q 16（长 128）；
// 20,000 行共 532,480,000 次乘加 = 1.06496 GFLOP（摘要称 1.08 GFLOP，
// 约数一致，差约 1.4%，应为摘要取整）。
//
// 精度：float（f32）。Rust direct.rs 用 f32，C 探针须与之同构；初版重建误用
// double，量得上限恰为摘要一半（AVX2 26.8 vs 53.3、AVX-512 53.5 vs 106.9
// GFLOPS），已纠正为 float（该次偏差记录见 flops-probe-double-run*.log）。
//
// 输入：每层 8 套不同输入向量（X1[8][64]、X2[8][128]、XQ[8][128]，共约
// 10 KiB），第 r 行用第 r%8 套。8 套不同输入是防编译器折叠所必需：
// blocked-8 的 8 行若共用同一输入，GCC 的 GVN 会证明 8 条累加链初值与更新
// 全同、折叠成 1 条（初版 double 重建即因此量得 blocked-8 仅 14.9 ms、
// 折算 71.6 GFLOPS，高于实测上限，是假数）。8 套输入使 8 行的 FMA 操作数
// 各不相同，折叠不再成立；权重仍全行共用（行块的本意就是分摊权重载入）。
//
// 上限循环：a_k = a_k * 0.999 + d_k（d_k 为各链不同的小常数），收敛于
// ~1000×d_k 有界值，避免指数增长冲到 inf；FMA 本身的执行与计数值无关。
//
// 编译：gcc -O3 -march=native -o /tmp/flops_probe flops_probe.c
// 运行：/tmp/flops_probe（每项 5 次重复，打印全部原始值 + 中位数）。
// 注意：本机是共享 VM，数字随邻居负载摆动；摘要的两组运行数亦有摆动
// （如 rowwise 31.8/32.2 ms），应以中位数与区间为准，不得只报最好一次。

#include <immintrin.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define ROWS 20000
#define REPS 5

static double now_s(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec + ts.tv_nsec * 1e-9;
}

static double median5(double v[REPS]) {
    double s[REPS];
    memcpy(s, v, sizeof s);
    for (int i = 0; i < REPS; i++)
        for (int j = i + 1; j < REPS; j++)
            if (s[j] < s[i]) {
                double t = s[i];
                s[i] = s[j];
                s[j] = t;
            }
    return s[REPS / 2];
}

// (a) 纯 AVX2 FMA 上限：8 条独立 ymm 累加链，吞吐量界。
// 每次迭代 8 条 FMA × 16 flop = 128 flop。
static double __attribute__((noinline)) ceiling_avx2(void) {
    const long iters = 200000000L;
    __m256 b = _mm256_set1_ps(0.999f);
    __m256 a0 = _mm256_set1_ps(0.001f), a1 = _mm256_set1_ps(0.002f);
    __m256 a2 = _mm256_set1_ps(0.003f), a3 = _mm256_set1_ps(0.004f);
    __m256 a4 = _mm256_set1_ps(0.005f), a5 = _mm256_set1_ps(0.006f);
    __m256 a6 = _mm256_set1_ps(0.007f), a7 = _mm256_set1_ps(0.008f);
    __m256 d0 = _mm256_set1_ps(0.001f), d1 = _mm256_set1_ps(0.002f);
    __m256 d2 = _mm256_set1_ps(0.003f), d3 = _mm256_set1_ps(0.004f);
    __m256 d4 = _mm256_set1_ps(0.005f), d5 = _mm256_set1_ps(0.006f);
    __m256 d6 = _mm256_set1_ps(0.007f), d7 = _mm256_set1_ps(0.008f);
    double t0 = now_s();
    for (long i = 0; i < iters; i++) {
        a0 = _mm256_fmadd_ps(a0, b, d0);
        a1 = _mm256_fmadd_ps(a1, b, d1);
        a2 = _mm256_fmadd_ps(a2, b, d2);
        a3 = _mm256_fmadd_ps(a3, b, d3);
        a4 = _mm256_fmadd_ps(a4, b, d4);
        a5 = _mm256_fmadd_ps(a5, b, d5);
        a6 = _mm256_fmadd_ps(a6, b, d6);
        a7 = _mm256_fmadd_ps(a7, b, d7);
    }
    double t1 = now_s();
    float buf[8];
    _mm256_storeu_ps(buf, _mm256_add_ps(_mm256_add_ps(a0, a1), _mm256_add_ps(a2, a3)));
    double chk = buf[0] + buf[1] + buf[2] + buf[3] + buf[4] + buf[5] + buf[6] + buf[7];
    _mm256_storeu_ps(buf, _mm256_add_ps(_mm256_add_ps(a4, a5), _mm256_add_ps(a6, a7)));
    chk += buf[0] + buf[1] + buf[2] + buf[3] + buf[4] + buf[5] + buf[6] + buf[7];
    printf("  [avx2 ceiling checksum %.6f]\n", chk);
    double flops = (double)iters * 8.0 * 16.0;
    return flops / (t1 - t0) / 1e9;
}

// (b) 纯 AVX-512 FMA 上限：8 条独立 zmm 累加链。
// 每次迭代 8 条 FMA × 32 flop = 256 flop。
static double __attribute__((noinline)) ceiling_avx512(void) {
    const long iters = 200000000L;
    __m512 b = _mm512_set1_ps(0.999f);
    __m512 a0 = _mm512_set1_ps(0.001f), a1 = _mm512_set1_ps(0.002f);
    __m512 a2 = _mm512_set1_ps(0.003f), a3 = _mm512_set1_ps(0.004f);
    __m512 a4 = _mm512_set1_ps(0.005f), a5 = _mm512_set1_ps(0.006f);
    __m512 a6 = _mm512_set1_ps(0.007f), a7 = _mm512_set1_ps(0.008f);
    __m512 d0 = _mm512_set1_ps(0.001f), d1 = _mm512_set1_ps(0.002f);
    __m512 d2 = _mm512_set1_ps(0.003f), d3 = _mm512_set1_ps(0.004f);
    __m512 d4 = _mm512_set1_ps(0.005f), d5 = _mm512_set1_ps(0.006f);
    __m512 d6 = _mm512_set1_ps(0.007f), d7 = _mm512_set1_ps(0.008f);
    double t0 = now_s();
    for (long i = 0; i < iters; i++) {
        a0 = _mm512_fmadd_ps(a0, b, d0);
        a1 = _mm512_fmadd_ps(a1, b, d1);
        a2 = _mm512_fmadd_ps(a2, b, d2);
        a3 = _mm512_fmadd_ps(a3, b, d3);
        a4 = _mm512_fmadd_ps(a4, b, d4);
        a5 = _mm512_fmadd_ps(a5, b, d5);
        a6 = _mm512_fmadd_ps(a6, b, d6);
        a7 = _mm512_fmadd_ps(a7, b, d7);
    }
    double t1 = now_s();
    double chk = (double)_mm512_reduce_add_ps(_mm512_add_ps(
        _mm512_add_ps(a0, a1), _mm512_add_ps(a2, a3)));
    chk += (double)_mm512_reduce_add_ps(_mm512_add_ps(
        _mm512_add_ps(a4, a5), _mm512_add_ps(a6, a7)));
    printf("  [avx512 ceiling checksum %.6f]\n", chk);
    double flops = (double)iters * 8.0 * 32.0;
    return flops / (t1 - t0) / 1e9;
}

// 横向约简：__m256 -> 标量和。
static inline float hsum256(__m256 v) {
    __m128 lo = _mm256_castps256_ps128(v);
    __m128 hi = _mm256_extractf128_ps(v, 1);
    __m128 s = _mm_add_ps(lo, hi);
    __m128 sh = _mm_shuffle_ps(s, s, _MM_SHUFFLE(1, 0, 3, 2));
    s = _mm_add_ps(s, sh);
    sh = _mm_shuffle_ps(s, s, _MM_SHUFFLE(2, 3, 0, 1));
    return _mm_cvtss_f32(_mm_add_ss(s, sh));
}

// 单次 AVX2 点积（长 n，4 条累加链，末尾一次横向约简）。
static inline float dot_avx2(const float *w, const float *x, int n) {
    __m256 s0 = _mm256_setzero_ps(), s1 = _mm256_setzero_ps();
    __m256 s2 = _mm256_setzero_ps(), s3 = _mm256_setzero_ps();
    int i = 0;
    for (; i + 31 < n; i += 32) {
        s0 = _mm256_fmadd_ps(_mm256_loadu_ps(w + i), _mm256_loadu_ps(x + i), s0);
        s1 = _mm256_fmadd_ps(_mm256_loadu_ps(w + i + 8), _mm256_loadu_ps(x + i + 8), s1);
        s2 = _mm256_fmadd_ps(_mm256_loadu_ps(w + i + 16), _mm256_loadu_ps(x + i + 16), s2);
        s3 = _mm256_fmadd_ps(_mm256_loadu_ps(w + i + 24), _mm256_loadu_ps(x + i + 24), s3);
    }
    for (; i < n; i++) {
        s0 = _mm256_add_ps(s0, _mm256_set_ps(0, 0, 0, 0, 0, 0, 0, w[i] * x[i]));
    }
    __m256 s = _mm256_add_ps(_mm256_add_ps(s0, s1), _mm256_add_ps(s2, s3));
    return hsum256(s);
}

// 单次 AVX-512 点积（长 n，4 条累加链，末尾一次横向约简）。
static inline float dot_avx512(const float *w, const float *x, int n) {
    __m512 s0 = _mm512_setzero_ps(), s1 = _mm512_setzero_ps();
    __m512 s2 = _mm512_setzero_ps(), s3 = _mm512_setzero_ps();
    int i = 0;
    for (; i + 63 < n; i += 64) {
        s0 = _mm512_fmadd_ps(_mm512_loadu_ps(w + i), _mm512_loadu_ps(x + i), s0);
        s1 = _mm512_fmadd_ps(_mm512_loadu_ps(w + i + 16), _mm512_loadu_ps(x + i + 16), s1);
        s2 = _mm512_fmadd_ps(_mm512_loadu_ps(w + i + 32), _mm512_loadu_ps(x + i + 32), s2);
        s3 = _mm512_fmadd_ps(_mm512_loadu_ps(w + i + 48), _mm512_loadu_ps(x + i + 48), s3);
    }
    __m512 s = _mm512_add_ps(_mm512_add_ps(s0, s1), _mm512_add_ps(s2, s3));
    return _mm512_reduce_add_ps(s);
}

// 权重与输入：L1 128×64、L2 128×128、Q 16×128（行主序）；
// 输入每层 8 套（见文件头：防 GVN 折叠）。
static float *W1, *W2, *WQ, *X1[8], *X2[8], *XQ[8];

static void init_data(void) {
    W1 = malloc(sizeof(float) * 128 * 64);
    W2 = malloc(sizeof(float) * 128 * 128);
    WQ = malloc(sizeof(float) * 16 * 128);
    uint64_t s = 0x9E3779B97F4A7C15ull;
    float *all[3] = {W1, W2, WQ};
    size_t ns[3] = {128 * 64, 128 * 128, 16 * 128};
    for (int k = 0; k < 3; k++)
        for (size_t i = 0; i < ns[k]; i++) {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            all[k][i] = (float)(s % 1000) / 1000.0f - 0.5f;
        }
    for (int r = 0; r < 8; r++) {
        X1[r] = malloc(sizeof(float) * 64);
        X2[r] = malloc(sizeof(float) * 128);
        XQ[r] = malloc(sizeof(float) * 128);
        float *xs[3] = {X1[r], X2[r], XQ[r]};
        size_t xn[3] = {64, 128, 128};
        for (int k = 0; k < 3; k++)
            for (size_t i = 0; i < xn[k]; i++) {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                xs[k][i] = (float)(s % 1000) / 1000.0f - 0.5f;
            }
    }
}

// (c) 行式点积：每行 272 次点积、每次横向约简；返回毫秒。
static double __attribute__((noinline)) rowwise_avx2(void) {
    double sink = 0.0;
    double t0 = now_s();
    for (int r = 0; r < ROWS; r++) {
        int s = r & 7;
        for (int j = 0; j < 128; j++) sink += dot_avx2(W1 + j * 64, X1[s], 64);
        for (int j = 0; j < 128; j++) sink += dot_avx2(W2 + j * 128, X2[s], 128);
        for (int j = 0; j < 16; j++) sink += dot_avx2(WQ + j * 128, XQ[s], 128);
    }
    double t1 = now_s();
    printf("  [rowwise checksum %.6f]\n", sink);
    return (t1 - t0) * 1e3;
}

// (d) blocked-8：8 行一组，权重载入一次、8 条累加链分摊；返回毫秒。
// 8 行各用一套不同输入（X*[k]），使 8 条链的操作数各不相同、防 GVN 折叠。
static double __attribute__((noinline)) blocked8_avx2(void) {
    double sink = 0.0;
    double t0 = now_s();
    for (int r = 0; r < ROWS; r += 8) {
        for (int j = 0; j < 128; j++) {
            const float *w = W1 + j * 64;
            __m256 s[8];
            for (int k = 0; k < 8; k++) s[k] = _mm256_setzero_ps();
            for (int i = 0; i < 64; i += 8) {
                __m256 wv = _mm256_loadu_ps(w + i);
                for (int k = 0; k < 8; k++)
                    s[k] = _mm256_fmadd_ps(wv, _mm256_loadu_ps(X1[k] + i), s[k]);
            }
            for (int k = 0; k < 8; k++) sink += hsum256(s[k]);
        }
        for (int j = 0; j < 128; j++) {
            const float *w = W2 + j * 128;
            __m256 s[8];
            for (int k = 0; k < 8; k++) s[k] = _mm256_setzero_ps();
            for (int i = 0; i < 128; i += 8) {
                __m256 wv = _mm256_loadu_ps(w + i);
                for (int k = 0; k < 8; k++)
                    s[k] = _mm256_fmadd_ps(wv, _mm256_loadu_ps(X2[k] + i), s[k]);
            }
            for (int k = 0; k < 8; k++) sink += hsum256(s[k]);
        }
        for (int j = 0; j < 16; j++) {
            const float *w = WQ + j * 128;
            __m256 s[8];
            for (int k = 0; k < 8; k++) s[k] = _mm256_setzero_ps();
            for (int i = 0; i < 128; i += 8) {
                __m256 wv = _mm256_loadu_ps(w + i);
                for (int k = 0; k < 8; k++)
                    s[k] = _mm256_fmadd_ps(wv, _mm256_loadu_ps(XQ[k] + i), s[k]);
            }
            for (int k = 0; k < 8; k++) sink += hsum256(s[k]);
        }
    }
    double t1 = now_s();
    printf("  [blocked8 checksum %.6f]\n", sink);
    return (t1 - t0) * 1e3;
}

// (e) AVX-512 行式：与 (c) 同构，zmm 点积。
static double __attribute__((noinline)) rowwise_avx512(void) {
    double sink = 0.0;
    double t0 = now_s();
    for (int r = 0; r < ROWS; r++) {
        int s = r & 7;
        for (int j = 0; j < 128; j++) sink += dot_avx512(W1 + j * 64, X1[s], 64);
        for (int j = 0; j < 128; j++) sink += dot_avx512(W2 + j * 128, X2[s], 128);
        for (int j = 0; j < 16; j++) sink += dot_avx512(WQ + j * 128, XQ[s], 128);
    }
    double t1 = now_s();
    printf("  [rowwise512 checksum %.6f]\n", sink);
    return (t1 - t0) * 1e3;
}

int main(void) {
    init_data();
    double v[REPS];
    const double gflop = 2.0 * ROWS * (128.0 * 64 + 128.0 * 128 + 16.0 * 128) / 1e9;

    printf("flops_probe (rebuilt 2026-12-19, stage 5 I-7; float, 20000 rows, %.5f GFLOP)\n", gflop);

    for (int i = 0; i < REPS; i++) v[i] = ceiling_avx2();
    printf("pure AVX2 FMA ceiling: median %.1f GFLOPS (runs:", median5(v));
    for (int i = 0; i < REPS; i++) printf(" %.1f", v[i]);
    printf(")\n");

    for (int i = 0; i < REPS; i++) v[i] = ceiling_avx512();
    printf("pure AVX512 FMA ceiling: median %.1f GFLOPS (runs:", median5(v));
    for (int i = 0; i < REPS; i++) printf(" %.1f", v[i]);
    printf(")\n");

    for (int i = 0; i < REPS; i++) v[i] = rowwise_avx2();
    printf("rowwise 20k: median %.1f ms (%.1f GFLOPS effective) (runs:", median5(v),
           gflop / (median5(v) / 1e3));
    for (int i = 0; i < REPS; i++) printf(" %.1f", v[i]);
    printf(")\n");

    for (int i = 0; i < REPS; i++) v[i] = blocked8_avx2();
    printf("blocked8 20k: median %.1f ms (%.1f GFLOPS effective) (runs:", median5(v),
           gflop / (median5(v) / 1e3));
    for (int i = 0; i < REPS; i++) printf(" %.1f", v[i]);
    printf(")\n");

    for (int i = 0; i < REPS; i++) v[i] = rowwise_avx512();
    printf("rowwise512 20k: median %.1f ms (%.1f GFLOPS effective) (runs:", median5(v),
           gflop / (median5(v) / 1e3));
    for (int i = 0; i < REPS; i++) printf(" %.1f", v[i]);
    printf(")\n");
    return 0;
}
