/**
 * 判断设备是否具备可用的终端后端组件。
 * - 1.106+ 已全面切换到 termd（capabilities.backend === "termd"，ttyd 固定为 false），以 termd 为准；
 * - 兼容旧版远程设备（≤ 1.105）：未切换到纯 termd 时，termd 或 ttyd 任一可用即可。
 */
export function hasTerminalBackend(capabilities) {
  if (!capabilities || typeof capabilities !== "object") return false;
  if (capabilities.backend === "termd") return Boolean(capabilities.termd);
  return Boolean(capabilities.termd || capabilities.ttyd);
}
