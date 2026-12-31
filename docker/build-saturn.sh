#!/usr/bin/env bash
set -euo pipefail

BIN_NAME="${1:-yaul-showcase}"
WORKSPACE="${WORKSPACE:-/workspace}"
SDK_DIR="${SDK_DIR:-${WORKSPACE}}"
PROJECT_MANIFEST="${PROJECT_MANIFEST:-${WORKSPACE}/Cargo.toml}"
CD_SRC_DIR="${CD_SRC_DIR:-${WORKSPACE}/examples/${BIN_NAME}/cd}"
AUDIO_DIR="${AUDIO_DIR:-}"
OUT_DIR="${OUT_DIR:-${WORKSPACE}/out}"
OUT_PREFIX="${OUT_PREFIX:-${BIN_NAME}}"
ISO_VOLID="${ISO_VOLID:-YAUL_RUST}"
CARGO_EXTRA_ARGS="${CARGO_EXTRA_ARGS:-}"
SKIP_BIN2352="${SKIP_BIN2352:-0}"
TARGET_DIR="${CARGO_TARGET_DIR:-${WORKSPACE}/target}"
STAGE_CD="/tmp/stage_cd"

mkdir -p "${OUT_DIR}"
rm -rf "${STAGE_CD}"
mkdir -p "${STAGE_CD}"

CHANNEL="$(sed -n 's/^channel *= *"\([^"]*\)".*/\1/p' /opt/rustc_codegen_gcc/rust-toolchain.toml)"
export CG_GCCJIT_LIBRARY_PATH="/opt/sh2eb-elf/lib/libgccjit.so"
export LD_LIBRARY_PATH="/opt/sh2eb-elf/lib"

echo "[1/5] Assembling SH-2 startup and primitive routines..."
sh2eb-elf-gcc -m2 -mb -c "${SDK_DIR}/crates/yaul/asm/crt0.S" -o /tmp/crt0.o
sh2eb-elf-gcc -m2 -mb -c "${SDK_DIR}/crates/yaul/asm/sh2.S" -o /tmp/sh2.o

echo "[1b/5] Assembling Motorola 68EC000 SCSP sound driver..."
m68k-linux-gnu-as -m68000 "${SDK_DIR}/crates/yaul/asm/m68k_sound.S" -o /tmp/m68k_sound.o
m68k-linux-gnu-ld -T "${SDK_DIR}/crates/yaul/asm/m68k_sound.ld" /tmp/m68k_sound.o -o /tmp/m68k_sound.elf
m68k-linux-gnu-objcopy -O binary /tmp/m68k_sound.elf /tmp/m68k_sound.bin
export YAUL_M68K_DRIVER_BIN="/tmp/m68k_sound.bin"
echo "m68k_sound.bin=$(stat -c %s "${YAUL_M68K_DRIVER_BIN}") bytes"

echo "[2/5] Building '${BIN_NAME}' (${OUT_PREFIX}) (#![no_std] + alloc) via rustc_codegen_gcc (${CHANNEL})..."
export RUSTFLAGS="-Zcodegen-backend=/opt/rustc_codegen_gcc/target/release/librustc_codegen_gcc.so -Cpanic=abort -Crelocation-model=static -Clink-arg=/tmp/crt0.o -Clink-arg=/tmp/sh2.o -Clink-arg=-T${SDK_DIR}/boot/saturn.ld -Clink-arg=-Wl,--gc-sections -Clink-arg=-Wl,--no-warn-rwx-segments"

EXTRA_ARGS=()
if [ -n "${CARGO_EXTRA_ARGS}" ]; then
  read -r -a EXTRA_ARGS <<< "${CARGO_EXTRA_ARGS}"
fi

cargo +"${CHANNEL}" build --release \
  --manifest-path "${PROJECT_MANIFEST}" \
  -p "${BIN_NAME}" --bin "${BIN_NAME}" \
  --target "${SDK_DIR}/targets/sh2eb-unknown-none.json" \
  -Z build-std=core,alloc,compiler_builtins \
  -Z build-std-features=compiler-builtins-mem \
  -Z json-target-spec \
  ${EXTRA_ARGS[@]+"${EXTRA_ARGS[@]}"}

ELF_SRC="${TARGET_DIR}/sh2eb-unknown-none/release/${BIN_NAME}.elf"
cp "${ELF_SRC}" "${OUT_DIR}/${OUT_PREFIX}.elf"

echo "[3/5] Extracting raw SH-2 binary (0.BIN)..."
sh2eb-elf-objcopy -O binary "${OUT_DIR}/${OUT_PREFIX}.elf" "${STAGE_CD}/0.BIN"
RAW_SIZE="$(stat -c %s "${STAGE_CD}/0.BIN")"
if [ "${RAW_SIZE}" -lt 131072 ]; then
  truncate -s 131072 "${STAGE_CD}/0.BIN"
fi
FIRST_READ_SIZE="$(stat -c %s "${STAGE_CD}/0.BIN")"
cp "${STAGE_CD}/0.BIN" "${OUT_DIR}/0.BIN"
echo "0.BIN raw=${RAW_SIZE} bytes, padded=${FIRST_READ_SIZE} bytes"

echo "[4/5] Building IP.BIN..."
sh2eb-elf-as --isa=sh2 --big -I/opt/saturn-ip -o /tmp/ip.o "${SDK_DIR}/boot/ip.sx"
sh2eb-elf-gcc -m2 -mb -nostdlib -nostartfiles \
  -T"${SDK_DIR}/boot/ip.ld" \
  "-Wl,--defsym=__first_read_size=${FIRST_READ_SIZE}" \
  /tmp/ip.o -o "${OUT_DIR}/IP.BIN"

echo "[5/5] Packaging ISO9660 + MODE1/2352 BIN/CUE..."
cp "${SDK_DIR}/boot/cd/ABS.TXT" "${SDK_DIR}/boot/cd/BIB.TXT" "${SDK_DIR}/boot/cd/CPY.TXT" "${STAGE_CD}/"
ISO_SRCS=("${STAGE_CD}")
if [ -d "${CD_SRC_DIR}" ]; then
  ISO_SRCS+=("${CD_SRC_DIR}")
fi
rm -f "${OUT_DIR}/${OUT_PREFIX}.iso" "${OUT_DIR}/${OUT_PREFIX}.bin" "${OUT_DIR}/${OUT_PREFIX}.cue"

xorriso -as mkisofs \
  --norock \
  -sysid "SEGA SEGASATURN" \
  -volid "${ISO_VOLID}" \
  -volset "" \
  -publisher "SEGA ENTERPRISES, LTD." \
  -preparer "SEGA ENTERPRISES, LTD." \
  -appid "SEGA ENTERPRISES, LTD." \
  -iso-level 1 \
  -input-charset iso8859-1 \
  -no-bak \
  -abstract "ABS.TXT" \
  -biblio "BIB.TXT" \
  -copyright "CPY.TXT" \
  -generic-boot "${OUT_DIR}/IP.BIN" \
  -o "${OUT_DIR}/${OUT_PREFIX}.iso" \
  "${ISO_SRCS[@]}"

if [ "${SKIP_BIN2352}" = "0" ]; then
  ISO2BIN="${SDK_DIR}/docker/iso2bin2352.py"
  if [ ! -f "${ISO2BIN}" ]; then
    ISO2BIN="/usr/local/bin/iso2bin2352.py"
  fi
  if [ -n "${AUDIO_DIR}" ] && [ -d "${AUDIO_DIR}" ]; then
    python3 "${ISO2BIN}" "${OUT_DIR}/${OUT_PREFIX}.iso" "${OUT_DIR}/${OUT_PREFIX}.bin" "${OUT_DIR}/${OUT_PREFIX}.cue" --audio-dir "${AUDIO_DIR}"
  else
    python3 "${ISO2BIN}" "${OUT_DIR}/${OUT_PREFIX}.iso" "${OUT_DIR}/${OUT_PREFIX}.bin" "${OUT_DIR}/${OUT_PREFIX}.cue"
  fi
fi

echo "=== Build Summary (${OUT_PREFIX}) ==="
sh2eb-elf-readelf -h "${OUT_DIR}/${OUT_PREFIX}.elf"
sh2eb-elf-size "${OUT_DIR}/${OUT_PREFIX}.elf"
ls -lh "${OUT_DIR}/${OUT_PREFIX}.elf" "${OUT_DIR}/0.BIN" "${OUT_DIR}/IP.BIN" "${OUT_DIR}/${OUT_PREFIX}.iso"
if [ "${SKIP_BIN2352}" = "0" ]; then
  ls -lh "${OUT_DIR}/${OUT_PREFIX}.bin" "${OUT_DIR}/${OUT_PREFIX}.cue"
fi
