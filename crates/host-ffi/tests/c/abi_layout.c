/*
 * rusera_host.h 的 C11 独立自检：只包含头文件本身的静态断言 + 运行期 sizeof/offsetof。
 *
 * 编译（工程根 = workspace-android/crates/host-ffi）：
 *   cc -std=c11 -Wall -Wextra -Werror -pedantic -I include -c tests/c/abi_layout.c
 *   cc -std=c11 -Wall -Wextra -Werror -pedantic -I include tests/c/abi_layout.c -o abi_layout
 *   ./abi_layout
 *
 * 它不链接 rusera_host_ffi：只证明「头文件可独立编译 + 布局与 Rust 侧一致」。
 * 运行期读数与 Rust `src/abi.rs` 的 offset_of 断言、以及 tests/abi_layout.rs 同值。
 */

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

#include "rusera_host.h"

static int failures = 0;

static void check_int(const char *what, long got, long want) {
  if (got != want) {
    printf("FAIL %s: got %ld want %ld\n", what, got, want);
    failures++;
  }
}

static void check_size(const char *what, size_t got, size_t want) {
  if (got != want) {
    printf("FAIL %s: got %zu want %zu\n", what, got, want);
    failures++;
  }
}

int main(void) {
  /* 版本常量：major 是破坏性位，minor 只增不改布局。 */
  check_int("RUSERA_HOST_ABI_MAJOR", (long)RUSERA_HOST_ABI_MAJOR, 2);
  check_int("RUSERA_HOST_ABI_MINOR", (long)RUSERA_HOST_ABI_MINOR, 0);
  check_int("RUSERA_HOST_ABI_VERSION", (long)RUSERA_HOST_ABI_VERSION, 0x00020000);
  check_int("RUSERA_INPUT_TEXT_CAP", (long)RUSERA_INPUT_TEXT_CAP, 32);

  /* 错误码取值（int32_t 语义，成功 0，其余负）。 */
  check_int("RUSERA_OK", (long)RUSERA_OK, 0);
  check_int("RUSERA_E_INVALID_ARG", (long)RUSERA_E_INVALID_ARG, -1);
  check_int("RUSERA_E_INVALID_HANDLE", (long)RUSERA_E_INVALID_HANDLE, -2);
  check_int("RUSERA_E_DECODE", (long)RUSERA_E_DECODE, -3);
  check_int("RUSERA_E_PANIC", (long)RUSERA_E_PANIC, -4);
  check_int("RUSERA_E_UNSUPPORTED", (long)RUSERA_E_UNSUPPORTED, -5);
  check_int("RUSERA_E_SURFACE", (long)RUSERA_E_SURFACE, -6);
  check_int("RUSERA_E_LIMIT", (long)RUSERA_E_LIMIT, -8);

  /* RuseraSurfaceDesc：48 B，指针字段在 32/40（8 B 对齐）。 */
  check_size("sizeof(RuseraSurfaceDesc)", sizeof(RuseraSurfaceDesc), 48);
  check_size("offsetof(struct_size)", offsetof(RuseraSurfaceDesc, struct_size), 0);
  check_size("offsetof(abi_version)", offsetof(RuseraSurfaceDesc, abi_version), 4);
  check_size("offsetof(kind)", offsetof(RuseraSurfaceDesc, kind), 8);
  check_size("offsetof(width_px)", offsetof(RuseraSurfaceDesc, width_px), 16);
  check_size("offsetof(height_px)", offsetof(RuseraSurfaceDesc, height_px), 20);
  check_size("offsetof(scale)", offsetof(RuseraSurfaceDesc, scale), 24);
  check_size("offsetof(window)", offsetof(RuseraSurfaceDesc, window), 32);
  check_size("offsetof(display)", offsetof(RuseraSurfaceDesc, display), 40);

  /* RuseraInputEvent：76 B，text 在 44（4 B 对齐）。 */
  check_size("sizeof(RuseraInputEvent)", sizeof(RuseraInputEvent), 76);
  check_size("offsetof(kind)", offsetof(RuseraInputEvent, kind), 4);
  check_size("offsetof(x)", offsetof(RuseraInputEvent, x), 8);
  check_size("offsetof(y)", offsetof(RuseraInputEvent, y), 12);
  check_size("offsetof(delta_x)", offsetof(RuseraInputEvent, delta_x), 16);
  check_size("offsetof(delta_y)", offsetof(RuseraInputEvent, delta_y), 20);
  check_size("offsetof(buttons)", offsetof(RuseraInputEvent, buttons), 24);
  check_size("offsetof(modifiers)", offsetof(RuseraInputEvent, modifiers), 28);
  check_size("offsetof(keycode)", offsetof(RuseraInputEvent, keycode), 32);
  check_size("offsetof(focused)", offsetof(RuseraInputEvent, focused), 36);
  check_size("offsetof(text_len)", offsetof(RuseraInputEvent, text_len), 40);
  check_size("offsetof(text)", offsetof(RuseraInputEvent, text), 44);

  /* RuseraFrameStats：128 B 旧前缀 + 淘汰回执 272 B + 文字效果尾部 16 B = 416 B。 */
  check_size("sizeof(RuseraFrameStats)", sizeof(RuseraFrameStats), 416);
  check_size("offsetof(instances)", offsetof(RuseraFrameStats, instances), 8);
  check_size("offsetof(draw_calls)", offsetof(RuseraFrameStats, draw_calls), 16);
  check_size("offsetof(atlas_fill_bits)", offsetof(RuseraFrameStats, atlas_fill_bits), 56);
  check_size("offsetof(image_fallbacks)", offsetof(RuseraFrameStats, image_fallbacks), 88);
  check_size("offsetof(fmt_bc7)", offsetof(RuseraFrameStats, fmt_bc7), 120);
  check_size("offsetof(missing_texture_count)", offsetof(RuseraFrameStats, missing_texture_count), 128);
  check_size("offsetof(missing_texture_ids)", offsetof(RuseraFrameStats, missing_texture_ids), 136);
  check_size("offsetof(missing_texture_ids_truncated)", offsetof(RuseraFrameStats, missing_texture_ids_truncated), 392);
  check_size("offsetof(effect_runs)", offsetof(RuseraFrameStats, effect_runs), 400);
  check_size("offsetof(effect_fallbacks)", offsetof(RuseraFrameStats, effect_fallbacks), 408);

  if (failures != 0) {
    printf("abi_layout: %d 项不一致\n", failures);
    return 1;
  }
  printf("abi_layout: OK（ABI 2.0 / SurfaceDesc 48 / InputEvent 76 / FrameStats 416）\n");
  return 0;
}
