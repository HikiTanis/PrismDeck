import { useEffect, useRef, useState } from "react";
import { Button } from "./components/ui";
import { Icon } from "./components/Icon";
import type { Language, ModelBreakdownRow, ReferencePrice } from "./types";

type Props = {
  row: ModelBreakdownRow;
  lang: Language;
  close: () => void;
  save: (price: ReferencePrice | null) => Promise<void>;
};

export function ModelPriceEditor({ row, lang, close, save }: Props) {
  const zh = lang === "zh";
  const dialog = useRef<HTMLDialogElement>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const fields = [
    ["input", zh ? "新增输入" : "Uncached input"],
    ["output", zh ? "输出" : "Output"],
    ["cacheRead", zh ? "缓存读取" : "Cache read"],
    ["cacheWrite", zh ? "缓存写入" : "Cache write"],
  ] as const;
  useEffect(() => {
    const element = dialog.current;
    element?.showModal();
    return () => element?.close();
  }, []);

  const submit = async (price: ReferencePrice | null) => {
    setError("");
    setBusy(true);
    try {
      await save(price);
      close();
    } catch (cause) {
      setError(String(cause));
      setBusy(false);
    }
  };

  return (
    <dialog
      ref={dialog}
      className="operation-dialog model-price-editor"
      aria-labelledby="model-price-title"
      onCancel={(e) => {
        e.preventDefault();
        if (!busy) close();
      }}
    >
      <div className="dialog-heading">
        <div>
          <h2 id="model-price-title">
            {zh ? "设置模型参考价" : "Set model reference price"}
          </h2>
          <small className="muted num model-price-name">{row.model}</small>
        </div>
        <Button
          variant="text"
          aria-label={zh ? "关闭" : "Close"}
          disabled={busy}
          onClick={close}
        >
          <Icon name="close" />
        </Button>
      </div>
      <form
        className="model-price-form"
        onSubmit={(event) => {
          event.preventDefault();
          const data = new FormData(event.currentTarget);
          const read = (key: keyof ReferencePrice) => Number(data.get(key));
          void submit({
            input: read("input"),
            output: read("output"),
            cacheRead: read("cacheRead"),
            cacheWrite: read("cacheWrite"),
          });
        }}
      >
        <p className="field-help">
          {zh
            ? "单位为美元 / 百万 token（USD / 1M）。仅用于该模型缺少官方单价的请求，保存后立即重算历史与驾驶舱费用。"
            : "USD per million tokens. Applies to unpriced requests for this model and immediately recalculates history and cockpit cost."}
        </p>
        <div className="model-price-fields">
          {fields.map(([key, label]) => (
            <label key={key} className="model-price-field">
              <span>{label}</span>
              <input
                className="ui-input num"
                name={key}
                type="number"
                min="0"
                max="1000000000"
                step="any"
                required
                disabled={busy}
                placeholder="0.00"
                defaultValue={row.referencePrice?.[key] ?? ""}
              />
            </label>
          ))}
        </div>
        {error && (
          <p className="update-error" role="alert">
            {error}
          </p>
        )}
        <div className="row model-price-actions">
          {row.referencePrice && (
            <Button
              variant="text"
              className="danger"
              disabled={busy}
              onClick={() => void submit(null)}
            >
              {zh ? "移除参考价" : "Remove price"}
            </Button>
          )}
          <div className="spacer" />
          <Button type="button" disabled={busy} onClick={close}>
            {zh ? "取消" : "Cancel"}
          </Button>
          <Button type="submit" variant="primary" disabled={busy}>
            {zh ? "保存" : "Save"}
          </Button>
        </div>
      </form>
    </dialog>
  );
}
