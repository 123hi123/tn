# TN — Test Node

節點穩定度測試工具。輸入 Clash 訂閱 URL，自動測試所有節點的連通性、延遲、抖動、丟包率、下載速度，產出綜合評級報告。

## 安裝

```bash
git clone https://github.com/123hi123/tn.git
cd tn
bash install.sh
```

## 使用

```bash
# 預設測試 2 分鐘，每 10 秒採樣
tn https://your-clash-subscription-url

# 自訂測試時長與間隔
tn https://your-url -d 600 -i 20   # 10 分鐘，每 20 秒採樣
```

## 測試指標

| 指標 | 說明 | 滿分 |
|------|------|------|
| 連通性 | 連線成功率 | 30 |
| 延遲 | HTTP TTFB (min/max/avg/P95) | 25 |
| 抖動 | 延遲標準差 | 20 |
| 丟包率 | 失敗連線比例 | 15 |
| 下載速度 | 2MB 檔案下載速率 | 10 |
| **總分** | | **100** |

## 評級標準

| 分數 | 等級 |
|------|------|
| 90+ | A+ 極優秀 |
| 80-89 | A 優秀 |
| 70-79 | B 良好 |
| 60-69 | C 一般 |
| 40-59 | D 差 |
| <40 | F 不可用 |

## 支援的代理協議

- **直接測試** (無需額外工具): `socks5`, `http`
- **透過 mihomo 核心**: `vless`, `vmess`, `trojan`, `shadowsocks`, `hysteria`, `hysteria2` 等所有 Clash 支援的協議

首次測試非 socks5/http 協議時，會自動下載 [mihomo](https://github.com/MetaCubeX/mihomo) 核心至 `~/.local/share/tn/mihomo`。

## 搭配使用

搭配 [quick-vless](https://github.com/123hi123/quick-vless) 一鍵部署 VLESS 節點後，直接用 TN 測試訂閱品質：

```bash
# 1. 在 VPS 上部署節點
quick-vless init --port 443 --sni www.microsoft.com
quick-vless user add test --expires 24h --traffic-limit 10GB

# 2. 在本機測試節點穩定度
tn http://your-vps:8443/sub/token -d 600 -i 20
```

## 輸出範例

```
==========================================
 綜合評級
==========================================
 總分: 100/100
 等級: A+ (極優秀)

   連通性: 30/30
   延遲:   25/25
   抖動:   20/20
   丟包:   15/15
   速度:   10/10
```
