def fixture
  yield; yield 1, a
end

yield; yield 1, a
