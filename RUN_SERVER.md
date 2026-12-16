# Запуск сервера

## Требования

- Rust (stable, проверено на 1.98).
- CMake не нужен — он требуется только клиенту.

## Сборка

```bash
cargo build -p rast_rupor_server
```

## Запуск

По умолчанию сервер слушает `0.0.0.0:8080`, база SQLite — файл `rast_rupor.db`
(создаётся автоматически вместе с миграциями):

```bash
cargo run -p rast_rupor_server
```

Успешный запуск — строка в логе:

```
INFO server: server listening bind_addr=0.0.0.0:8080
```

## Конфигурация через переменные окружения

- `RAST_RUPOR_BIND_ADDR` — адрес bind, по умолчанию `0.0.0.0:8080`.
- `RAST_RUPOR_DB_PATH` — путь к файлу SQLite, по умолчанию `rast_rupor.db`.

Пример:

```bash
RAST_RUPOR_BIND_ADDR=127.0.0.1:9000 RAST_RUPOR_DB_PATH=/tmp/rupor.db cargo run -p rast_rupor_server
```

## Проверка живости

WebSocket-эндпоинт — `/ws`. Обычный HTTP-запрос к нему вернёт 400, что означает,
что сервер отвечает и ждёт WebSocket-upgrade:

```bash
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8080/ws
```

## Замечания

- Сервер ретранслирует уже закодированные аудио-пакеты и не декодирует звук.
- В БД хранятся только Argon2id-хэши паролей и SHA-256 от сессионных токенов.
- Для запуска на публичном адресе убедитесь, что порт открыт в firewall/НAT
  и что clients могут достучаться по `ws://<адрес>:8080/ws`.
