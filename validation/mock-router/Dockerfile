# Test-only image: the scripted model provider for the isolated validation stack.
# It refuses to start unless MOCK_ROUTER_PROFILE=validation is set by that stack's compose file,
# so the image is inert anywhere else. Standard library only; it opens no outbound connection.
FROM python:3.13-slim
WORKDIR /app
COPY mock_router.py ./
COPY scenarios ./scenarios
RUN useradd --system --no-create-home mock
USER mock
EXPOSE 8099
HEALTHCHECK --interval=5s --timeout=3s --retries=10 \
  CMD python -c "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8099/health', timeout=2)"
ENTRYPOINT ["python", "mock_router.py"]
