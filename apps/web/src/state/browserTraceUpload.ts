/** No-op trace upload hold: S5 Code never uploads browser traces. */
export function holdBrowserTraceUploads(): () => void {
  return () => {};
}
