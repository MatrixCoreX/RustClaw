class Failure(Exception):
    def __init__(self, code, retryable=False, provider_code=None):
        self.code = code
        self.retryable = retryable
        self.provider_code = provider_code
