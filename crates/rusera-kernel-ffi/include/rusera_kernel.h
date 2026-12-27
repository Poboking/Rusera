/* rusera_kernel.h — rusera Rust 内核 C ABI 1.0（M0 冻结最小集）。
 *
 * 契约：docs/agent/CONTRACT-RUST-KERNEL.md §2.5.2 / §2.5.3 / §4.3。
 * 规则：
 *   - 每个句柄只允许一个所有者线程调用（open 所在线程）；唯一可从任意线程调用的是
 *     rusera_kernel_abort（只写原子标志）。非所有者线程调用返回 RUSERA_STATUS_WRONG_THREAD。
 *   - 每个导出函数内部 catch_unwind；任何入参为 NULL/越界都返回 RUSERA_STATUS_INVALID_ARG，
 *     不会解引用。未注册或已注销的句柄（不在原生句柄注册表中；句柄本身为不透明 token，绝不解引用）返回 RUSERA_STATUS_INVALID_HANDLE。
 *   - cfg / in / out 的 wire 编码见 rusera-kernel-wire crate；回复缓冲由内核分配，
 *     调用方必须用 rusera_kernel_buf_free 释放。
 */
#ifndef RUSERA_KERNEL_H
#define RUSERA_KERNEL_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

#define RUSERA_KERNEL_ABI_MAJOR 1u
#define RUSERA_KERNEL_ABI_MINOR 0u
#define RUSERA_KERNEL_ABI_VERSION 0x00010000u

typedef struct RuseraKernel RuseraKernel;          /* opaque */
typedef struct RuseraByteBuf { uint8_t *ptr; uint32_t len; uint32_t cap; } RuseraByteBuf;

/* 状态码（符号值在 Rust 侧为 i32） */
enum {
  RUSERA_STATUS_OK = 0,
  RUSERA_STATUS_INVALID_ARG = 1,      /* null/越界/解码错的长 */
  RUSERA_STATUS_BAD_ABI = 2,          /* 信封 abi_major 不匹配 */
  RUSERA_STATUS_INVALID_HANDLE = 3,
  RUSERA_STATUS_REENTRANT = 4,        /* 同线程重入同一句柄 */
  RUSERA_STATUS_NOT_OPEN = 5,         /* 未 LoadArtifact 等 */
  RUSERA_STATUS_LOAD_ERROR = 6,       /* 产物/装载拒收；细节 last_error */
  RUSERA_STATUS_SCRIPT_ERROR = 7,     /* 脚本 Code/Exec 错（已记控制台后）；M0 不产生 */
  RUSERA_STATUS_OOM = 8,              /* 会话 Poisoned */
  RUSERA_STATUS_POISONED = 9,
  RUSERA_STATUS_ABORTED = 10,
  RUSERA_STATUS_PANIC = 11,           /* catch_unwind 兜底，细节 last_error */
  RUSERA_STATUS_WRONG_THREAD = 12     /* 非所有者线程调用（仅 abort 允许跨线程） */
};

uint32_t rusera_kernel_abi_version(void);
const char *rusera_kernel_abi_version_string(void);

/* cfg = wire 编码的 KernelConfig，失败返回非 OK 且 *out 保持 null。 */
int32_t rusera_kernel_open(const uint8_t *cfg, uint32_t cfg_len, RuseraKernel **out);

/* 唯一的业务入口。in/out 都是 wire 信封；out 由内核分配，调用方 rusera_kernel_buf_free 释放。 */
int32_t rusera_kernel_call(RuseraKernel *k, const uint8_t *in, uint32_t in_len, RuseraByteBuf *out);

/* 拉取尚未被 call 回复带走的事件批（无事件时返回空信封）。 */
int32_t rusera_kernel_drain(RuseraKernel *k, RuseraByteBuf *out);

/* 线程安全（任意线程可调）：置 abort 原子标志，当前 step 在检查点返回 RUSERA_STATUS_ABORTED。 */
void rusera_kernel_abort(RuseraKernel *k);

void rusera_kernel_buf_free(RuseraByteBuf *buf);
void rusera_kernel_close(RuseraKernel *k);

/* UTF-8 诊断文本拷贝进 out；out 由调用方 alloc（ptr 非空,len=容量），函数写 len=所需/已写。 */
int32_t rusera_kernel_last_error(const RuseraKernel *k, char *out, uint32_t cap, uint32_t *len);

#ifdef __cplusplus
}
#endif
#endif
/* RUSERA_KERNEL_H */
