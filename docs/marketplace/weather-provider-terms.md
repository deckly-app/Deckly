# Weather: provider decision before public release

Public documentation checked 2026-12-23 for [T05 / #22][task]. No provider contact, live weather requests or approval. This is a release recommendation, not legal clearance.

**Decided by the owner on 2026-12-24:** Weather covers the whole world and stays on Open-Meteo, so the US alternative below is not pursued. The questions to Open-Meteo about credit on keys, limits across installations and commercial streams are still open and have to be answered before Weather is listed.

**Hold public distribution on Open-Meteo, including paid access.** We have neither a confirmed link treatment for a physical key nor a fleet budget for free access. If worldwide coverage can wait, I recommend a US launch using National Weather Service (NWS) data and local city search, subject to the checks below. Otherwise keep [Weather #14][weather] blocked, not just its Marketplace listing: [#7][market] requires an approved Weather release for launch. Offline design and synthetic tests need not wait.

## Open-Meteo: permission to call is not permission to display

- **Data.** [Open-Meteo's licence][licence] offers API data under [CC BY 4.0][cc], including adaptation and commercial redistribution. That does not grant commercial access to its free servers. Neither the planned MIT plugin licence [in #14][weather] nor the server's AGPL covers the returned data. Preserve separate notices.
- **Free service.** The [terms, Non-Commercial Use][terms] allow personal home automation, private or nonprofit apps without ads or subscriptions, and voluntary tips. Ads, subscriptions, commercial products and promotion are commercial examples. Streams are not specifically classified. Treat sponsored, ad-supported, subscriber-funded and other business streams as commercial, even if the plugin is free. Don't assume a tip-only stream is otherwise eligible or that a private control on a commercial production is exempt. For uncertain uses require clarification or commercial access; do not silently enable free requests.
- **Paid service.** [Pricing and FAQ][pricing] include forecast and geocoding in Standard, commercial use and no minute/hour/day caps. Monthly budgets: Standard 1M, Professional 5M, Enterprise 50M+ calls. Budget against the subscription, not each installation; temporary lack of hard cutoffs is not permission to exceed it. The [subscription terms][terms] grant non-transferable service access during the subscription and still specify CC BY 4.0. No attribution waiver.
- **Bring your own key (BYOK).** If retained, use only the subscriber's own secret with `apikey` on `customer-api.open-meteo.com` and `customer-geocoding-api.open-meteo.com` ([pricing][pricing], [geocoding parameters][geo]). No bundled account, profile export, URL logging or fallback to free on key failure. Confirm third-party client use and how separate subscription budgets are isolated across installs. Disclose searches and coordinates sent; [free-service privacy terms][terms] mention IP collection and logs potentially containing coordinates for 90 days. Follow [#14][weather]: no location inference.

### Why a local throttle cannot guarantee free access

[Terms][terms] say **less than** 600 calls/minute, 5,000/hour and 10,000/day; [pricing][pricing] also lists 300,000/month. Stay below all four. Limits apply by **application and IP**; apps or IPs can be blocked without notice. Neither page explains application identity, aggregation across independent desktops, shared-IP allocation, window resets or whether geocoding draws from a separate pool. Do not promise each user a fresh allowance.

At [#14's 15-minute default][weather], one continuously visible city at one billable call per refresh costs 96/day. If pooled, 105 such installs cost 10,080/day; even 101 cost 300,576 in 31 days. Synchronized starts can hit the minute limit first. These are examples, not safe installation counts. [Pricing's call definition][pricing] allows fractional weights and counts more than ten variables or more than two weeks as multiple calls. Check the actual combined seven-action payload. Budget searches, extra locations, manual refreshes and retries too.

Share by visible location, stop when unused, cache, stagger starts, limit manual requests and retries, back off on throttling and surface exhausted capacity. These reduce traffic, not fleet risk. Obtain the aggregation rule and sufficient capacity or omit free mode; don't add tracking to simulate a fleet counter ([#7][market]).

### Where credit must travel

[CC BY 4.0 §§1, 3–4][cc] concerns sharing protected material publicly, including public display. Retain supplied creator/designated credits, copyright, licence and warranty notices, source URI where practicable and previous change notices; link the licence and identify new changes. A linked notice can be reasonable for the medium. Do not imply endorsement. Private viewing and broadcasting are different, but [Open-Meteo's display instruction][licence] explicitly asks for a link **next to every display**. Don't rely on CC flexibility alone to disregard that instruction.

- **Screens:** Put a clickable “Weather data by Open-Meteo.com” linking to `https://open-meteo.com/` beside readings, including cached views, previews and editor mirrors. Beside search results and selected provider locations, link Open-Meteo and credit [GeoNames][gn]. Link [CC BY 4.0][cc] and accessible notices there; describe actual changes such as filtered names, rounding, unit conversion, day grouping and mapping codes to original icons. Check the chosen [upstream sources][licence] for additional notices before release.
- **Places:** [Open-Meteo geocoding][geo] identifies GeoNames as the location source. [GeoNames terms][gn] allow commercial use and request a link or other reference; its [gazetteer readme][dump] confirms CC BY 4.0. This does not relax Open-Meteo service terms. Direct GeoNames web services have their own 10,000 credits/day and 1,000/hour per application username ([terms][gn]); those aren't extra Open-Meteo calls.
- **Physical keys and broadcasts:** A [72 × 72 key][weather] can appear without settings or editor chrome. A settings-only link, rotating credit, press-through action or printed domain is **not confirmed** to meet the adjacent-link instruction. Ask whether a legible permanent `Open-Meteo.com` on each face plus linked notices on press is acceptable, including cached and temporary faces, and what must remain visible in streams, recordings and crops. Include GeoNames where a sourced place appears; a user-authored label avoids displaying that name, not weather credit. Require an accepted treatment and verify readability on hardware and captured output before shipping either tier.

## Alternative: US forecast grids, no hosted geocoder

This route avoids both disputed Open-Meteo conditions rather than moving its credits elsewhere. It changes scope and needs owner agreement; it is not a verified drop-in replacement.

1. **Display and streaming.** [NWS API, Pricing][api] offers information free for any purpose. [NWS use rules][rules] put unmarked information in the public domain and permit lawful reuse. That supports commercial streams without a stated per-key link requirement. Restrict inputs to unencumbered government data; exclude third-party imagery and separately marked material. Use original icons, no agency branding, ownership or endorsement claims, and never present converted summaries as official. Link to the source in the app, identify changes and timestamps, and identify incorporated public-domain material as not copyright-protected in predominantly NWS works where required by the [notice rule][rules].
2. **Access and scale.** Use direct desktop requests with an application-identifying `User-Agent` and project contact, not a shared proxy. [NWS API authentication, pricing and FAQs][api] describe unpublished abuse limits, greater proxy risk and future key plans. No guaranteed per-install allowance. Apply the same sharing and backoff controls above, honor cache lifetimes and recheck authentication and capacity before rollout. No commercial subscription exception to throttling.
3. **Coverage.** Limit selection to supported US points. [NWS API FAQs][api] describe coordinate lookup, periodically refreshed grid mappings, seven-day raw/hourly forecasts and nearby station observations. Validate station provenance and availability, humidity, wind, temperature, precipitation probability **and its period**, and local-day boundaries against [all seven actions][weather]. Don't label a grid prediction as an observation. Calculate approximate sunrise/sunset locally and test polar days and time zones; [NOAA's calculation notes][solar] explain refraction and uncertainty, not a maintained service. Reject unsupported points explicitly.
4. **City search.** Package a dated, filtered [GeoNames US extract][dump] with regional names, coordinates and time zones. Search locally; keep sourced place text in the credited picker, not on keys. Use only user-written labels on hardware. Carry GeoNames, source, [CC BY 4.0][cc], supplied notices and filtering date/changes in the package and beside search results; preserve credit when sharing those screens. No runtime geocoder quota, at the cost of package size and data updates. Manual coordinates with user-selected time zone avoid the dataset but alone would drop [#14's city search][weather].

**Owner decision:** accept the regional limit and validate the alternative's exact fields, rights, notices, throttling and hardware output, or retain global scope and authorize written clarification of display, monetization and quota questions above. Record the evidence and recheck terms before release. Neither research nor a paid key clears the launch gate.

[task]: https://github.com/deckly-app/Deckly/issues/22
[weather]: https://github.com/deckly-app/Deckly/issues/14
[market]: https://github.com/deckly-app/Deckly/issues/7
[terms]: https://open-meteo.com/en/terms
[pricing]: https://open-meteo.com/en/pricing
[licence]: https://open-meteo.com/en/licence
[geo]: https://open-meteo.com/en/docs/geocoding-api
[cc]: https://creativecommons.org/licenses/by/4.0/legalcode.en
[gn]: https://www.geonames.org/export/
[dump]: https://download.geonames.org/export/dump/readme.txt
[api]: https://www.weather.gov/documentation/services-web-api
[rules]: https://www.weather.gov/disclaimer
[solar]: https://gml.noaa.gov/grad/solcalc/calcdetails.html
