import unittest
from history import shared_cases


class SharedWorkloads(unittest.TestCase):
    def test_failed_missing_and_different_model_runs_stay_out_of_the_success_subset(self):
        a = {"passed":True,"models":[("host","m")],"mode":"cli","issues":[]}
        series = {x:{"PERF-01":dict(a),"PERF-02":dict(a),"PERF-03":dict(a),
                     "PERF-04":dict(a)} for x in "ABCD"}
        series["B"]["PERF-02"]["passed"] = False
        series["C"]["PERF-03"]["models"] = [("host","other")]
        del series["D"]["PERF-04"]
        self.assertEqual(shared_cases(series),["PERF-01"])
