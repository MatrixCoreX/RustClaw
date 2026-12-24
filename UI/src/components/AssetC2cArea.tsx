import { useEffect, useId, useMemo, useRef, useState } from "react";
import { LocateFixed } from "lucide-react";
import { countries, type Area, type Translate } from "../lib/asset-c2c";

type Directory = Record<string, Record<string, Record<string, string[]>>>;
type City = [number, number, string, string, string];
export function countryNames(t: Translate) {
  const locale = t("zh-CN", "en-US");
  const names = new Intl.DisplayNames([locale], { type: "region" });
  const special: Record<string, string> = {
    HK: t("中国香港", "Hong Kong, China"), MO: t("中国澳门", "Macao, China"), TW: t("中国台湾", "Taiwan, China"),
  };
  return new Map(countries.map(code => [code, special[code] || names.of(code) || code] as const)
    .sort((a,b) => a[1].localeCompare(b[1], locale)));
}

// Coordinates are used once in memory. Only a suggested region is copied to editable fields.
function nearest(cities: City[], coords: GeolocationCoordinates) {
  const x = Math.cos(coords.latitude * Math.PI / 180);
  let best = 0.45 ** 2;
  let result: Area | undefined;
  for (const [lat, lon, country, province, city] of cities) {
    const distance = (lat - coords.latitude) ** 2 + (x * (lon - coords.longitude)) ** 2;
    if (distance < best) {
      best = distance;
      result = { country, province, city, district: "" };
    }
  }
  if (!result || coords.accuracy > 50000) throw new Error();
  return result;
}

export function AssetC2cArea({ t, value, onChange, filter = false }: {
  t: Translate; value: Area; onChange: (value: Area) => void; filter?: boolean;
}) {
  const id = useId();
  const seq = useRef(0);
  const [locating, setLocating] = useState(false);
  const [notice, setNotice] = useState("");
  const [directory, setDirectory] = useState<Directory>({});
  const names = useMemo(() => countryNames(t), [t]);
  useEffect(() => {
    const controller = new AbortController();
    void fetch("/asset-places.json", { signal: controller.signal }).then(r => r.json()).then(setDirectory).catch(() => {});
    return () => { controller.abort(); seq.current++; };
  }, []);
  const region = directory[value.country] || {};
  const cities = Object.hasOwn(region, value.province) ? [region[value.province]] : Object.values(region);
  const choices = {
    province: Object.keys(region).filter(Boolean),
    city: [...new Set(cities.flatMap(item => Object.keys(item)))],
    district: cities.flatMap(item => Object.hasOwn(item, value.city) ? item[value.city] : []),
  };
  const update = (v: Area) => { seq.current++; setLocating(false); setNotice(""); onChange(v); };
  const locate = async () => {
    const request = ++seq.current;
    setLocating(true);
    setNotice("");
    try {
      const [position, rows] = await Promise.all([
        new Promise<GeolocationPosition>((resolve, reject) => navigator.geolocation.getCurrentPosition(resolve, reject,
          { timeout: 12000, enableHighAccuracy: false, maximumAge: 600000 })),
        fetch("/asset-cities.json").then(r => r.json() as Promise<City[]>),
      ]);
      if (request !== seq.current) return;
      const match = nearest(rows, position.coords);
      onChange(match);
      setNotice(t("已填入附近城市，请核对。", "Check the suggested nearby city."));
    } catch {
      if (request === seq.current) setNotice(t("无法确定城市，请手动填写。", "Could not identify a city. Enter it manually."));
    } finally {
      if (request === seq.current) setLocating(false);
    }
  };
  const labels = { province: t("省 / 州", "State / province"), city: t("城市", "City"), district: t("区 / 县", "District") };
  return <div className="space-y-3">
    <div className="flex flex-wrap items-center gap-3">
      <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" disabled={locating} onClick={locate}>
        <LocateFixed className="h-4 w-4" />
        {locating ? t("正在定位…", "Locating…") : t("使用当前位置", "Use current location")}
      </button>
      <span role="status" className="text-xs text-[var(--theme-text-muted)]">
        {notice || t("仅在本机匹配附近城市，不发布坐标。", "City matching stays on this device. Coordinates are never posted.")}
      </span>
    </div>
    <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
      <label className="grid min-w-0 gap-1.5">{t("国家或地区", "Country or region")}
        <select className="theme-input w-full min-w-0" value={value.country}
          onChange={e => update({ country: e.target.value, province: "", city: "", district: "" })}>
          <option value="">{filter ? t("全部地区", "All areas") : t("请选择", "Choose…")}</option>
          {[...names].map(([code, label]) => <option key={code} value={code}>{label}</option>)}
        </select>
      </label>
      {(["province", "city", "district"] as const).map(field =>
        <label key={field} className="grid min-w-0 gap-1.5">{labels[field]}
          <input className="theme-input w-full min-w-0" list={id + field} autoComplete="off" maxLength={48}
            placeholder={filter || field !== "city" ? t("选填", "Optional") : t("请输入城市", "Enter city")}
            disabled={!value.country} value={value[field]}
            onChange={e => update({ ...value, [field]: e.target.value,
              ...(field === "province" ? { city: "", district: "" } : field === "city" ? { district: "" } : {}) })} />
          <datalist id={id + field}>
            {choices[field].filter(n => n.toLowerCase().includes(value[field].toLowerCase())).slice(0,100)
              .map(n => <option key={n} value={n} />)}
          </datalist>
        </label>)}
    </div>
  </div>;
}
