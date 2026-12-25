const WORDS = {
  0: "clear sky", 1: "mostly clear", 2: "partly cloudy", 3: "cloudy", 45: "fog", 48: "freezing fog", 51: "light drizzle", 53: "drizzle", 55: "heavy drizzle",
  56: "freezing drizzle", 57: "freezing drizzle", 61: "light rain", 63: "rain", 65: "heavy rain", 66: "freezing rain", 67: "freezing rain", 71: "light snow",
  73: "snow", 75: "heavy snow", 77: "snow grains", 80: "light showers", 81: "showers", 82: "violent showers", 85: "snow showers", 86: "heavy snow showers",
  95: "thunderstorm", 96: "thunderstorm with hail", 99: "thunderstorm with heavy hail",
};

function forecast(ctx, args, data) {
  const found = ctx.http.get("https://geocoding-api.open-meteo.com/v1/search", {params: {name: args.place, count: 1}}).check().json().results;
  if (!found || !found.length) return {items: [], note: `No place called ${args.place} was found.`};
  const [p] = found;
  const w = ctx.http.get("https://api.open-meteo.com/v1/forecast", {params: {
    latitude: p.latitude, longitude: p.longitude, timezone: "auto", forecast_days: Math.min(Math.max(args.days, 1), 14),
    current: "temperature_2m,weather_code,wind_speed_10m,precipitation",
    daily: "weather_code,temperature_2m_max,temperature_2m_min,precipitation_sum,precipitation_probability_max,wind_speed_10m_max",
  }}).check().json();
  const d = w.daily;
  return {
    place: [p.name, p.admin1, p.country].filter(Boolean).join(", "),
    now: {temperature_c: w.current.temperature_2m, weather: WORDS[w.current.weather_code] || "", wind_kmh: w.current.wind_speed_10m, rain_mm: w.current.precipitation},
    items: d.time.map((date, i) => ({
      id: date, date, weather: WORDS[d.weather_code[i]] || "", max_c: d.temperature_2m_max[i], min_c: d.temperature_2m_min[i],
      rain_mm: d.precipitation_sum[i], rain_chance: d.precipitation_probability_max[i], wind_kmh: d.wind_speed_10m_max[i],
    })),
  };
}
