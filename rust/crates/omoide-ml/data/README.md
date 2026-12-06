# Bundled data

## `rg_cities1000.zip`

`rg_cities1000.csv` as shipped by the Python package
[`reverse_geocoder` 1.5.1](https://github.com/thampiman/reverse-geocoder)
(identical to the `cities.csv` of the Rust crate `reverse_geocoder` 4.1.1),
deflate-compressed. SHA-256 of the CSV:
`1de56dc32b0308c6094d5d833441c8ca25827f24e9a6a4cc144223ab5f9b65bf`.

The data is derived from the [GeoNames](https://www.geonames.org/)
`cities1000`, `admin1CodesASCII` and `admin2Codes` dumps, licensed under
[Creative Commons Attribution 4.0](https://creativecommons.org/licenses/by/4.0/).

`omoide_ml::geocode` embeds it, so geocoding works offline like the Python
app (PLAN.md §5.10).
