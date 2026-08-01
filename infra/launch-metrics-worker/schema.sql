CREATE TABLE IF NOT EXISTS daily_events (
  day TEXT NOT NULL,
  event TEXT NOT NULL,
  channel TEXT NOT NULL,
  count INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (day, event, channel)
);
